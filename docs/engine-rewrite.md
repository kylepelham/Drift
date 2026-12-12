# Engine rewrite

Drift replaced the opencode engine it used to bundle with its own engine written in Rust.
This document is the plan of record for branch `v2.0`. Keep it current:
when a decision changes, change it here first. Milestone status lives in `CHECKLIST.md`.

## Why

- The "never edit upstream" rule was already fiction. `engine/overlays/` held 28 patch
  files (about 500 KB of diffs) applied at build time. That is a fork maintained in the
  most fragile format available.
- Drift needs a small number of providers done extremely well, not thirty done adequately
  through a flattening SDK layer.
- The Drift app and the Drift engine share one process, one database and one author.
  A sidecar speaking a foreign API adds latency, a second storage engine and a second
  set of semantics for no benefit.
- Drift is its own product. The config files, env vars, data paths and API should say so.

## Decisions

| Area | Decision |
|---|---|
| Approach | Clean-room rewrite in Rust, test driven. Upstream opencode is read as reference only (gitignored clone under `examples/opencode`). |
| Topology | Engine is a library crate linked into the Tauri process. The frontend always talks HTTP + WebSocket on loopback so local and remote share one client. No sidecars. |
| Phone UI | Android and the companion share the frontend. Below 720 CSS pixels, or on touch screens at most 500 pixels tall, settings become a labeled full-screen list, pickers become sheets, and composer controls use separate rows. Touch targets and keyboard behavior adapt to coarse pointers; desktop layout remains unchanged. See `docs/android.md`. |
| API | New. HTTP for request/response, one WebSocket for events and replies with a resume cursor. OpenAPI generated with `utoipa`; the TypeScript types are generated from it and a thin typed request wrapper (`src/engine/native/client.ts`) is maintained by hand over them. |
| Providers | Native wire adapters: Anthropic Messages, OpenAI Responses and Chat Completions, Gemini, OpenAI-compatible generic. Presets over the generic adapter: OpenRouter, xAI, LM Studio. Model makers' own routes (`llm/makers.rs`): Meta on Responses over SSE, Moonshot (Kimi), DeepSeek, Alibaba (Qwen) and Z.AI (GLM, Zhipu in China) on Chat Completions, MiniMax on Anthropic Messages, each with its regions and coding plans, which settings shows as tabs of one provider. Ollama, local and Cloud, on its own `/api/chat`. Bedrock (hand-rolled SigV4, env and profile credentials) and Vertex (service account JSON and ADC file) reuse the Anthropic and Gemini adapters. |
| Catalog | models.dev JSON fetched and cached, filtered to supported providers, with a bundled snapshot fallback. Each entry carries a tool profile (`edit` or `apply_patch`). |
| Auth | API keys. Anthropic subscription OAuth (PKCE; the `@ex-machina/opencode-anthropic-auth` tarball is the spec). OpenAI Codex OAuth (upstream `plugin/openai/codex.ts` is the spec; it signs in with Codex's own OAuth client and sends `originator: opencode`, the value OpenAI accepts from that integration, so Drift keeps it rather than risk an unrecognised originator being refused). Google AI Pro and Ultra through Antigravity's OAuth (`llm/antigravity.rs`; the `opencode-antigravity-auth` plugin and Antigravity's own language server are the spec). Credentials stored with the `keyring` crate; encrypted file fallback on headless Linux. A secret too long for one keychain entry is split into pieces under a fresh generation, and the head entry naming them is written last, so a crash mid-write leaves the old secret whole and a reader never mixes two. |
| Plugins | No JavaScript host. An internal `Hook` trait with serde-able input and output structs at the hook points; plugins are WebAssembly components run by wasmtime against the WIT in `crates/drift-engine/wit` (see "Plugins" below). |
| Tools | `read`, `edit`, `write`, `apply_patch`, `bash`, `glob`, `grep`, `webfetch`, `websearch` (2.4.0, see Web search), `todowrite`, `skill`, `question`, `task`, `read_thread`. M3 adds parent-scoped `task_output` and `task_stop` for background workers. Branch creation is never a model tool. |
| Dropped | The model-facing `lsp` tool (diagnostics after edits come from language servers instead; see Post-edit), `execute`, `plan`, share, ACP, TUI, CLI, Jev tool routing, Copilot, Azure, Cohere, Perplexity, GitLab, Venice, Poe, Alibaba, Gateway. |
| Edit | Exact first, on the LF view `read` shows, then two narrow tiers tried only when the one before found nothing (`tool::edit::matching`, after opencode v2's `edit` and its tests): typographic quotes, dashes and spaces read as ASCII, one character for one so offsets map back to the file's bytes, then trailing whitespace ignored per line. More than one match is a miss in every tier, overlapping matches included (`aa` in `aaa` is two), since either could be meant; `replace_all` changes the earliest that do not overlap. A match maps back to the file's own bytes and the replacement takes the line endings of the region it replaces: a line that keeps or takes the place of a region line (longest common subsequence) reuses that line's ending, new lines take the region's dominant ending, so a mixed CRLF and LF file keeps each region's endings instead of being rewritten whole. `old_string` and `new_string` that differ only in `\r` change line endings themselves and apply to the exact bytes; an edit that would write the same bytes back fails and says so. A file keeps its UTF-8 byte order mark through `edit`, and its CRLF endings and mark through `write` and `apply_patch` (`tool::text::TextFormat`); `apply_patch` keeps each line's own ending, a changed line taking the ending of the line it replaces and an inserted line its neighbour's, so a mixed file is never rewritten whole; `read` shows the text without the mark, so a match never has to include it. On a miss, return the closest region so the model can re-read cheaply; the tool text and the miss both say read's `N: ` prefix is not in the file, and a miss caused by copied prefixes says exactly that (still no fuzzy apply). `apply_patch`, offered only to the GPT and Codex models whose catalog profile asks for it, finds hunks as Codex's own `seek_sequence` does, because those models write patches that rely on it: exactly, then ignoring trailing whitespace, then surrounding whitespace, then with typographic dashes, quotes and spaces read as ASCII; the first pass that matches wins, and a miss shows the closest region as `edit` does. A hunk's `@@` context line must be in the file, as Codex requires; a missing one is a miss, not a search from the top. `apply_patch` replaces `edit` and `write` for models whose catalog profile says so. It follows the same rules: every existing file it adds over, deletes or moves onto must have been read this session (so a secret needs its own read approval before it can reach a diff), while an update needs no read, since its hunks must match the file, as `edit`'s exact, unique `old_string` must; a match proves only the text it changed, so an edit or hunk does not count the file as read for a later overwrite, delete or move, while a file a patch adds whole does; every source and move destination is a separate edit ask (`Tool::asks`), any refusal refusing the call; and the whole patch is read, checked and worked out before any file changes. Only a missing file counts as absent; any other read error (denied, locked, a directory) stops preparation, and so does an update to a file that is not UTF-8 (a Windows-1252 page, say), which `edit` refuses too: decoding it loosely and writing it back would replace every such byte in the whole file. Every whole-file write the engine makes (`edit`, `write`, `apply_patch`, and undo and redo putting a file back) goes to a sibling file swapped into place (`tool::stage::replace`), so a failed write never truncates its target. Each replacement is one row in `staged_replacement` (migration 14): the destination, the staged sibling (`.<name>.drift-<8 hex>.tmp`) and the backup the swap may leave (same name, `.bak`), written in one statement before either file exists. After the swap, and at startup before any tool can run (`recover_leftovers`), the pair is settled: if the destination is missing and the backup exists, the backup is moved back first; only then are the siblings removed. The moment a swap succeeds the row is marked `swapped` (migration 15), before the backup is removed: from then on the backup is old content, so a backup that could not be removed yet (a scanner holding it) is only ever deleted later, never restored, even if the file has been deleted on purpose meanwhile. Until then it sits beside the file, so it can show in `git status`. If that move or a removal fails, both files and the row stay, and the next start tries again; rows are forgotten together in one short transaction only after their files are settled, and the store lock is never held across file I/O. A row whose paths are not exactly what the engine would name for its destination is dropped without touching any file. `write` treats only a missing file as new: a file it cannot read or decode still exists, so it must have been read first, and any other read error stops the write. A file last modified while one of the session's own foreground commands ran counts as the model's own: it needs no read, and its change on disk is not someone else's. On Windows an existing file is swapped with `ReplaceFileW` and no ignore flags, so its ACL and attributes carry over or the write fails; if the swap moved the original aside and could not put the new file in, it is moved back, and if even that fails the error names where the original is. A file another program holds open without delete sharing cannot be swapped: the swap is tried five times 200 ms apart, since such a hold is usually brief, then the write fails with that reason and the file is left as it was. One held without read sharing fails earlier, when undo records it (`snapshot::blob`): that read is tried the same way, then the error names the file as open in another program. A share that cannot swap in one step (`\wsl.localhost` answers `ERROR_NOT_SUPPORTED`) gets a plain move of the staged file over the original instead. Resolved paths drop Windows' verbatim prefix, a share's `\\?\UNC\` included, so results name a WSL file as `//wsl.localhost/...`. On Unix the mode carries over; owner, group, extended attributes and POSIX ACLs are the new file's. On both, a file with other hard links is not written through them: the patched path gets a new file and the other links keep the old content. On a failure every step through the failing one is put back (a step already in its before state is left alone) and the error names any file that could not be. |
| Post-edit | Formatter hooks only: built-in table, `drift.json` can add or disable, failures logged and never surfaced to the model. A formatter that changed the file is named in the result ("the file no longer matches what you wrote; read it again"), so the next edit is not built on stale text. Then opt-in checks (`drift.json` `checks`, any linter or type checker) run once per step, their problems added to the step's last writing call. Language servers (`lsp`) report the errors each writing call left, after its formatters: about thirty from opencode's list (`lsp/table.rs`: Rust, TypeScript, Deno, Python, Go, C and C++, C#, F#, Java, Ruby, PHP, Swift, Dart, Slang's `slangd` and more), each used only when its command is on PATH; Drift never downloads one by itself. A copy installed only in the project's `node_modules/.bin` is never started, since a cloned repository could commit one, and a server starts with `NoDefaultCurrentDirectoryInExePath=1` so a cmd shim never runs a project's own `node.cmd`. Each is rooted where opencode roots it: the nearest marker (a lockfile, `go.mod`, `*.csproj`), a Cargo workspace above a crate, the workspace when there is none, and for Deno and jdtls only under their own files; one server runs per root, so a monorepo's packages each get theirs. A server starts when a file it handles is first read (as opencode's `touchFile`), so it has initialized by the first edit, or failing that on the first write (its process tree adopted, stopped after ten idle minutes or with the engine). A server that offers pull diagnostics (`diagnosticProvider`, or `textDocument/diagnostic` registered later, as Roslyn does) is asked for each touched file; the others publish. The call waits up to 3 s for the touched files' errors, at most ten per file and thirty in all, appended to its result and kept in its metadata (`diagnostics`); a server still initializing, whether a read or the call itself started it, gets until 10 s after its launch and its 3 s from when it is ready, so a new file's first write hears even a server slower to start than the wait (slangd on a busy machine); a server that is missing, crashes (even before initializing) or answers late adds nothing and holds nothing up, and one that cannot start is not tried again at that root for five minutes (one root's failure never holds back another's). One lock per root and server is held across a start, so reads in parallel start one server, not one each. The user's `drift.json` `lsp` adds, replaces (`command`, `extensions`, optional `language`) or turns off (`false`) a server; a project's file may only turn one off, since a server starts by itself. A plugin built for the `languages` world adds servers the same way, beneath drift.json's own (`Hooks::lsp_config`). A server drift.json or a plugin adds roots at the edited file's nearest `.git` (a submodule's own) inside the workspace, else the workspace, so a shader server in a vendored repository sees that repository; Drift passes no include paths. Plugins also add grammars the app highlights with (`GET /grammars`; see extensibility.md), and the engine serves its own after theirs (Slang's, from `data/grammars`). Settings > Language servers lists every server (`GET /lsp`, `lsp/status.rs`): the built-ins less those a plugin or drift.json replaces, the plugins' (named by plugin), then drift.json's own, grouped as installed, not installed and turned off. Each shows its state: off, not installed, installed (starts when needed), running, works (a Check started it in the workspace, or an empty folder, and it answered `initialize` within 30 s; `POST /lsp/check`) or did not start (a check or a real start failed). A server installed only inside the project is still listed as installed, and its Check reports that it is installed only inside the project rather than starting it. Hovering one says what it gives Drift. A missing server offers Install when one of its install commands' programs is on PATH (built-ins in `lsp/setup.rs`: npm or bun for the Node servers, rustup, go, dotnet tool, gem, opam, ghcup; a plugin's from its required `setup`; `POST /lsp/install` runs only the listed server's own commands, ten minutes at most, and a failure shows its output's tail), its guide link, or for a plugin's server with neither the plugin's note on where it comes from; installing or checking forgets the server's recent start failures so it is tried again at once. The switch writes `false` into the user's drift.json `lsp` or takes it away (`PUT /lsp/enabled`), never touching a server the file defines itself. |
| Snapshot and revert | Kept. Shell out to `git` with a shadow git dir per worktree. Snapshot before every writing tool. Revert restores a snapshot; diffs are computed between snapshots. |
| MCP | Native `rmcp` (stdio, streamable HTTP, deprecated HTTP+SSE, OAuth), 2026-07-28 stateless servers found by probing with the handshake as fallback. Reconnect and reload designed in rather than patched on; no approval step. |
| Storage | One `drift.db`, one writer, WAL, strict tables. Engine tables live beside the existing shell tables. |
| Config | `drift.json` at the project root, `.drift/{agents,commands,skills}/`, `~/.config/drift/`. Instructions from `AGENTS.md` and `CLAUDE.md`: global (`~/.config/drift/AGENTS.md`), every directory up to the repository root, and subdirectories as their files are read. `drift.json` `instructions` lists more files: a path relative to that file, a glob (`docs/rules/**/*.md`, walked as git lists files, at most 50 matches in name order), or in the user's own file also absolute or `~/`; URLs are not fetched. Skills from `.drift/skills`, `.agents/skills` and `.claude/skills` up to the repository root, `skillPaths`, and `~/.config/drift/skills`, `~/.agents/skills`, `~/.claude/skills`. No runtime `opencode.json` fallback. |
| Identity | `DRIFT_*` env vars, `~/.local/share/drift` data dir. A one-time migrator runs on first launch. MIT attribution for opencode stays in `licenses/`. |
| Permissions | Upstream semantics (allow, deny, ask; path globs; "always" kept for the workspace; agent overrides) reimplemented once, with a single protocol. A deny rule is checked before any kept "always". |
| Session tree | Shared session storage, distinct ownership: `task` creates a hidden worker in foreground or background; the user spawns an independent sibling conversation with `/spawn <instruction>`. A conversation's parent link is provenance, not worker cancellation ownership. See "Subagents and branches" and "Background-worker implementation". |
| Platforms | Windows first. CI builds Windows, macOS and Linux. OS specifics live in one `platform` module. |

## Layout

```
Cargo.toml                 workspace
crates/drift-engine/       library
  src/
    api/                   axum router, ws hub, openapi
    session/               tree, turn loop, compaction, snapshot, revert
    llm/                   Provider trait, adapters, catalog, auth
    tool/                  Tool trait, registry, profiles, one module per tool
    edit/                  edit matcher, apply_patch parser, formatter and check runners
    mcp/                   rmcp client, reconnect
    config/                drift.json, agents, commands, skills, instructions
    permission/ question/ hook/ store/ platform/
crates/drift-engined/      headless binary: parse args, run the engine
crates/drift-migrate/      imports opencode.db, opencode.json and auth.json once
src-tauri/                 depends on drift-engine; remote.rs stops proxying
tests/conformance/         bun test, black-box over HTTP and WS with recorded providers
```

One crate until compile times force a split. The vendored opencode tree, its overlays, plugins
and build scripts were deleted at M4.

## API

```
GET    /health                              version, uptime
GET    /openapi.json
GET    /workspaces          POST /workspaces
GET    /workspaces/{id}/config              merged drift.json, agents, commands, skills
GET    /providers           GET  /models     catalog with auth state
POST   /providers/{id}/auth/{method}        key, oauth start, oauth callback
DELETE /providers/{id}/auth
GET    /providers/{id}/server  PUT          a local server's address and window limit (drift.json)
GET    /sessions?workspace=&cursor=&archived=&parent=&subagents=active
POST   /sessions                            {workspace, parent?, visibility?, title?}
GET    /sessions/{id}       PATCH           DELETE archives
GET    /sessions/{id}/messages?before=&limit=
POST   /sessions/{id}/turns                 {parts, model, agent, variant} -> 202 {session, message}
POST   /sessions/{id}/abort                 -> {aborted}
POST   /sessions/{id}/subagent              {arguments} the user's /subagent -> 202 {receipt?, queued?}
GET    /sessions/{id}/tasks                 workers the session launched, finished ones included, without results
GET    /tasks/{id}                          one worker's state and result
POST   /tasks/{id}/abort                    stop one worker and nothing else
POST   /sessions/{id}/calls/{call}/background  a running command or subagent goes on in the background
POST   /sessions/{id}/front                 {processId | taskId} the running turn waits for it
POST   /sessions/{id}/aside                 {question} -> {answer, cost}: /btw, nothing saved
POST   /sessions/{id}/compact               {model?, variant?}
POST   /sessions/{id}/fork                  {atMessage?}
POST   /sessions/{id}/move                  {workspaceId}
POST   /sessions/export                     {ids}
POST   /sessions/import                     {workspaceId, backup}
POST   /sessions/{id}/revert                {messageId}
POST   /sessions/{id}/unrevert
GET    /sessions/{id}/todos
GET    /sessions/{id}/review/{message}      what the turn started by prompt `message` changed
GET    /workspaces/{id}/review?source=&target=  uncommitted | branch (merge-base) | commit
GET    /workspaces/{id}/review/refs         repo?, branch, other branches, 50 recent commits
GET    /mcp                 POST /mcp/{id}/connect | disconnect | auth
GET    /find/files?q=
WS     /events?cursor=
```

A request body may be up to 64 MB (`api::MAX_REQUEST_BYTES`; axum's own default is 2 MB): a prompt
carries its attachments as base64, so a 2.5 MB screenshot is a 3.4 MB request. The composer checks
a prompt's size against the same limit before sending and names it, since a browser sees a request
cut off mid-upload only as a failed fetch.

Server to client over the socket: `session.*`, `message.*`, `part.delta`,
`permission.asked`, `question.asked`, `todo.updated`, `mcp.*`. Client to server:
`permission.reply`, `question.reply`, `workspace.open` (the folder the client shows, or null). M3 adds typed worker lifecycle/progress events
and generated completion inputs, separate from conversation creation.
Every event carries a monotonic `seq`. The first
frame is `hello` with the engine's random `instance` id and current `seq`. Reconnecting
with `cursor` replays from a ring buffer; a cursor that has aged out, or that is past the
head because it came from another process, returns `resync` and the client hydrates. A
client that sees a different `instance` in `hello` hydrates as well. Events that arrive
while a hydrate is in flight are held and applied after it, skipping any the snapshot
already covered. A text or reasoning part still streaming is read as far as its deltas have
gone (the store keeps it in memory, in step with what was published, and writes it to disk
every 2 s and as it closes, so a crash loses at most that much), and each `part.delta` names
its `offset`, the text's length before it in UTF-16 units, so a client whose snapshot already
holds a delta skips it and one cut short mid-delta completes it. An offset beyond the cached
prefix is a gap: the client leaves the text and revision unchanged and requests reconciliation.
Reconciliation waits for an in-flight transcript reload and fetches a newer snapshot after it.
Snapshot merging preserves newer live metadata but accepts a longer compatible text prefix
and snapshot-only parts from HTTP. Part-removal tombstones prevent stale snapshots from restoring
explicitly deleted parts, even when no part was cached at removal time. A later authoritative part
update clears its tombstone; purging the session clears the tombstones with its revision records.
Deltas for a removed part are ignored, so they do not cause repeated reconciliation requests.
A resume that needs no
hydrate brings the client back online by itself (`resumed`).

## Data model

Added to `drift.db`: `workspace`, `session` (id, workspace_id, parent_id, visibility,
title, archived_at, model, agent), `message` (id, session_id, role, seq, created_at,
finished_at, cost, tokens), `part` (id, message_id, seq, kind, json), `todo`,
`snapshot` (session_id, message_id, git_ref), `permission_rule`, `mcp_server`,
`mcp_token`. Attachments reuse the shell's content-addressed `blob` table.

For M3 background work, keep child transcripts in the same store and add
`subagent_job` plus parent-notification records. Persist job/run identity, parent
session/cancellation generation, originating admitted call, mode and selection
reason, chosen agent/model/config/tool revision, state, usage and result reference.
Terminal result and notification commit together; parent attachment is idempotent
by job/run identity. Do not store secret credentials in job JSON.

## Milestones

Exit criteria are the guard against scope creep. A milestone is done when every line
under it is true, not before.

### M0: skeleton

- Cargo workspace; `drift-engine` compiles and links into `src-tauri`.
- axum on loopback inside the Tauri process, `/health`, `/openapi.json`.
- WS hub with `seq`, ring buffer, `cursor` replay, `resync`.
- SQLite migrations for the tables above.
- Generated TS client wired into `src/engine/`.
- Perf baselines recorded against the current engine: cold start to first event,
  prompt-to-first-token engine overhead, system prompt plus tool schema tokens per turn.

### M1: vertical slice

- Anthropic adapter: API key and subscription OAuth, streaming, tool calls, thinking.
- Turn loop, `read`, `edit`, `write`, `bash`, `glob`, `grep`.
- Exact-match edit with closest-region miss reporting.
- Permissions end to end, snapshot before writes, persistence.
- Drift UI works against the new API for real tasks.
- Conformance tests with recorded Anthropic responses, including partial-chunk cases.

### M2: breadth

- OpenAI: Responses API, Codex OAuth, `apply_patch` profile. Gemini. OpenAI-compatible
  generic with presets.
- MCP through rmcp: stdio and HTTP; reconnect/reload are M3 lifecycle work.
- `todowrite`, `skill`, blocking `question`, `webfetch`. Async questions are M3 work. `todowrite`
  answers in one line ("Todo list updated: 3 of 5 done, now: <item>", or `next:` when nothing is
  in progress): the list is in the call the model just made, so echoing it back only costs tokens
  in every later request.
- Formatter hooks.
- Config loading: `drift.json`, agents, commands, skills, instruction files.

### M3: tree and lifecycle

- `task` foreground and background subagents; durable launch/completion delivery,
  bounded supervision, attributed approvals and restart interruption handling.
- User spawned threads (`/spawn <instruction>`); `read_thread`. Background workers remain
  tasks on the parent, not independent sidebar conversations.
- Async questions and MCP reconnect/reload deferred from M2.
- Fork (bounded and active), move with busy guard.
- Compaction with recovery, retry with model switch.
- Revert and diff, shell timeout, per-session runtime config snapshots.
- Bedrock, Vertex, xAI and Z.ai presets.

#### Subagents and branches

Two different things share the `session` table; `visibility` says which, never `parent_id` alone.
Product rationale: `docs/research/m3-conversations-and-subagents.md`.

| | Subagent (`hidden`) | Branch (`sibling` with `parent_id`) |
| --- | --- | --- |
| Purpose | Help finish the parent's goal | Pursue a separate goal |
| Created by | The model, through `task`; the user, through `/subagent` | The user, through `/spawn` only |
| Context | A self-contained delegation prompt | A copy of the source's finished messages plus the user's instruction, with the source cutoff recorded |
| Output | Foreground returns a result; background returns launch receipt then a later completion input | Its own transcript |
| Stop | Explicit parent Stop cancels owned work; a parent turn naturally ending does not cancel background jobs | Independent; stopping the source does not stop it |
| Permissions | Inherits the parent's auto-accept | Its own |
| Sidebar | Under the parent while running, waiting on the user, or open | Normal top-level row, header links back to the source |
| History | Opened from the task card in the parent transcript | A conversation like any other |

- The current foreground `task` creates the subagent, titled `<description> (@<agent> subagent)`,
  and waits for it. The result follows how the child's turn ended, which the turn loop records
  (`TurnEnd`): a stop wins however it landed (mid-request, mid-tool or mid-compaction), otherwise the
  last attempt decides, skipping only *finished* compaction summaries. A reply (clipped at 20k
  chars) is the result; a failed or stopped turn fails the call, never falling back to an earlier
  reply or a summary. A reply that stopped at the output limit is `incomplete`: its partial text is
  kept in the result, marked as not a complete answer, and the call and task fail. A reply the
  provider's safety filter ended, or whose request a safety classifier blocked outright (OpenAI's
  `cyber_policy` 400, a content filter error), is `refused` and fails the same way. Its result only
  says the subagent stopped early and to rephrase the request: it names no filter and drops the
  partial text, so the parent's own reply does not trip the filter in turn. Incomplete and refused
  are read from the message's typed `ending`; the blocked request from its error. Either way the call
  keeps `metadata.sessionId` and `metadata.outcome` (`replied`, `incomplete`, `refused`, `failed`,
  `stopped`) for drill-down.
  Listings include subagent records for inspection; the sidebar shows only
  active/awaiting-attention workers. Background mode is described below.
- A finished subagent can be continued: `task` with `task_id` (one of this conversation's, not
  still running) records a new task on the same hidden session (`Store::resume_task`), so the
  subagent keeps everything it saw and the prompt only needs the follow-up; its agent stays as it
  was. Every result ends with `(task_id: ...)` so the model can do so; the UI's card hides that
  line. `task_for_session` answers with the newest task of a session. The session takes the new
  call's description as its title, so the sidebar names the job it is doing now. A call to continue
  one still running is refused before anything starts; the UI shows it as an ordinary failed call,
  not as that worker, which carries on under its own row.
- Delegation is three levels deep by default, as Claude Code's spawn depth is. Settings >
  Execution > Subagents > Subagent depth (`delegationDepth`, 1 to 3) sets it; above 1, subagents
  delegate too: a subagent is offered `task` while it is fewer levels down than the setting, and
  `task` refuses from one any deeper. Its own subagents run as a conversation's do, in the
  foreground or with `run_in_background`. A background one's result steers into the subagent's
  running turn, or, once that turn has ended, is held and runs its next turn (`deliver_claimed`
  never starts one by itself in a hidden session). A subagent whose turn ends with its own workers
  still running or unread gives up its slot and waits for them like a `wake` command
  (`tasks/waiting.rs`), so it reports only after all of them have; when it ends any other way, those
  still running are stopped. Foreground calls in one message still run at once, Stop reaches them
  through the call's own token, and they
  take no background slot. `task_output`, `task_stop` and `read_thread` stay with conversations,
  and a subagent cannot be branched from. Explore lists its tools without `task`, so it never
  delegates (Claude's Explore is denied its Agent tool the same way).
- Ultra (Claude Code's Ultracode, without its Workflow script engine): a toggle under the composer's
  thinking levels (the trigger shows its icon while on) stores
  `Session::ultra` (migration 56, `PATCH /sessions/{id}`; a new thread gets it before its first
  prompt goes). While on and the conversation can delegate, the system prompt carries an `ultra`
  source (`session/prompts/ultra.txt`): orchestrate subagents on every substantive task, fan out
  per phase, refute findings with independent subagents through different lenses, judge
  independent designs, search until a round finds nothing new, finish with a completeness check,
  cost no object. Switched mid-conversation it reaches the model as an `instruction_update` like
  any other source, so the cached prefix holds. Its subagents do not inherit it.
- The model cannot create branches; there is no `spawn_thread` tool. It may suggest one in prose.
  `read_thread` lets a conversation check on a branch taken from it when the user asks.
- The user can start a subagent themselves: `/subagent [seq|async] [model] <prompt>`
  (`session/command/subagent.rs`, `POST /sessions/{id}/subagent {arguments}`), so an investigation
  or a piece of work runs without its context landing in the conversation. It is the `task` tool's
  worker in every way that matters (agent `general`, no tags, the named model, else `general`'s own,
  else the conversation's, admitted, run, recorded and delivered by `session/tasks.rs`); only the
  launch differs. A workspace whose config has a problem, or has no usable `general`, refuses it.
  The first word picks the timing, `async` when it is neither; the next is a model when it is
  `provider/model` of a catalog provider (which must then have it, else 400 and nothing starts) or a
  bare id the catalog knows (the conversation's provider first); everything after is the prompt,
  its first six words the description. A subagent's own transcript or an archived conversation
  cannot run it.
  - `async` records a background task with `reason: "user"` (the dock says "started by you") and
    starts it at once under the conversation's Stop scope, even while a turn runs. Then a note goes
    into the conversation as a user message (its text for the model, plus a `command` part so the
    transcript shows `/subagent ...`): the user started this subagent themselves, its task id,
    description and prompt, and that its result arrives later. The note is admitted as a steered
    prompt is but starts no turn: a running turn reads it at its next step, an idle conversation at
    its next turn. The result is delivered as any background result is, and that is what wakes an
    idle conversation. Background tasks turned off in Settings refuse it (400). As a `task` call
    would be, it is refused (403, same words) from a read-only agent such as plan unless `general`
    is read-only, and when the conversation's rules deny `task` for `general`; an `ask` rule lets it
    through, since typing the command is the approval it would ask for. A worker that
    cannot even plan is reported to the user and marked delivered, so the conversation never hears
    of it.
  - `seq` admits a turn whose prompt is the note (saying the `task` call that follows was made for
    the user) and whose first call is an engine-made foreground `task` (`Bootstrap`, as a
    delegating command's), so the turn starts with the worker's result as the call's result and
    the model carries on from it. Like every engine-made `task` call, it records `reason: "user"`. While another job runs, the job waits in the prompt queue as the
    text `/subagent ...` (so the queue row shows it and editing it edits the job); the drain
    recognises that text (`subagent::queued_arguments`) and runs the job when its place comes.
    "Send now" on it runs it in the background instead when a turn is still running; with
    background tasks off it keeps its place, marked to send again once the turn ends.
- A side question, `/btw <question>` (`session/turn/aside.rs`, `POST /sessions/{id}/aside`), as
  Claude Code's: one request on the conversation's next step as it stands (same system prompt,
  tools and history, so the prompt cache serves it), with the earlier side questions of this run of
  Drift (20 at most, in memory) and the question wrapped in a note that it has no tools and gets
  one reply. A turn running meanwhile is untouched; neither question nor answer is saved, and its
  cost joins the conversation's total. The answer shows in a panel above the composer until closed
  (its X, or Escape before Escape stops the turn) or replaced by the next `/btw`.
- Spawning is one call, no drafting request and no review. `POST /sessions/{id}/spawn {instruction}`
  copies the source's finished messages (the fork copy, so compaction markers and boundaries carry
  over) into a sibling linked by `parent_id`, records `branch_cutoff`, titles it with the
  instruction's first six words, and submits the instruction as typed, on the source's model and
  level. Each request puts a "this is a new thread spawned from the conversation above; work only
  on what follows" line before the thread's first own prompt; it is never stored. Copied messages
  keep their times, so they are the ones older than the thread (`branch::is_copied`); the UI folds
  them behind one "Started with the conversation from <source>" row that expands them, as a
  compaction summary does, and shows the instruction as a folded "New thread" row. The model
  reads the copied conversation itself and decides what matters.
  It starts on its own abort token and returns 201 with the session. An empty instruction (400
  `instruction`) or a subagent source (400 `subagent`) creates nothing.
- A spawned thread differs from a fork only in its link to the source and its first prompt; see below.

#### Fork and move

- `POST /sessions/{id}/fork {atMessage?}` copies the source's finished messages and their parts,
  with fresh ids, into a new top-level conversation titled `<title> (fork)`. The copy goes 100
  messages per transaction, parts copied inside SQLite (only a compaction boundary is read, to
  remap it), so a long history is never loaded into memory nor holds the database for long; the
  fork stays archived, out of every list, until the last page lands, and one a crash cut short is
  purged with the other archived sessions. If a selected message is gone by the time its page is
  copied (a committed undo), the partial fork is deleted and the request fails with 409 `changed`,
  never a fork with holes in it. The selected cutoff must still exist when the copy starts.
  Every failure after creation, including the final read-record copy or publication transaction,
  attempts to delete the partial copy. If cleanup fails too, the original error is returned and
  the cleanup failure is logged; the copy stays archived for later purging.
  Which messages count is decided from message rows plus which of them still has a tool call
  pending or running. Without `atMessage` it copies through the last stable message: if a turn is
  running, its finished steps come along and the copy stops before the first reply in that turn still streaming
  or with a call still running, and before any prompt the turn has not answered yet, so a fork never
  ends on a question or holds a call that will never get its result. A long turn can be forked while
  it works, steered or not. With `atMessage` it stops at that message, which must be within that
  stable part. Spawning a thread cuts the same way. A fork has no parent link; it is a copy, not a worker or
  a branch. The copy keeps compaction markers, so the fork sees the same context as its source;
  `/fork active` and `/fork all` are one operation. Boundaries are remapped to the copied ids.
  A stale streaming message or open call from an earlier turn does not limit that cutoff. Any
  unfinished calls copied from older history become interrupted errors in the copy, preserving
  partial output and leaving the source untouched; they never wait for a result in the fork.
- `POST /sessions/{id}/move {workspaceId}` moves the session and its subagents (hidden
  descendants at any depth). Branches stay where they are. It returns 409 while any of them is
  running or still planning, because a turn keeps the workspace path it planned with. A turn
  claims its session *before* planning (credential refresh included), and the move checks and
  updates while holding claims off (`Turns::while_idle`), so no turn is admitted in between.
- Backups (`session::backup`): `POST /sessions/export {ids}` returns the sessions with their
  subagents as one `Backup` (`format: "drift-sessions"`, `version: 1`), each with its messages,
  parts (attachments are inline data URLs) and todos. Messages an undo hid are left out and the
  undo marker dropped; a reply still streaming is saved as aborted. `POST /sessions/import
  {workspaceId, backup}` restores into that workspace through the migration's importer
  (`begin_import`, pages of 200 messages, `finish_import`), live and unarchived, keeping every id:
  a session already present is skipped, never overwritten, and one deleted since it was imported
  can be imported again (`allow_reimport`). An id not shaped as Drift makes them (`id::well_formed`:
  a prefix, `_` and letters and digits) is skipped, since ids name folders such as a conversation's
  scratch, and a subagent whose parent is neither present nor restored is skipped with its own
  subagents. A sibling thread whose parent is not present stands
  alone. The import route reads up to 1 GB, every other route 64 MB. Keeping ids is what later
  syncing builds on: the same conversation on two machines is the same id. The sidebar offers it
  as "Back up to file" on a thread, and "Back up all threads" and "Import threads from file" on a
  workspace. The file is `drift-<name>-<date>.json`: the desktop asks where to save it (the shell's
  `save_json_file`, never offered to remote devices) and says where it went; a browser downloads it.
  Undo history (shadow blobs) is not in
  a backup, so a restored conversation cannot undo file changes; its undo records keep only paths
  inside the workspace, so a crafted file can never make undo delete or overwrite a file elsewhere.
- Re-pointing a workspace at a new folder moves nothing: sessions reference the workspace id and
  the shell rewrites the shared `workspace` row. The UI refuses while any session there is running,
  for the same reason as move.

#### Per-action models

Every job the engine does can run on its own model, chosen under Settings > Prompts.

| Agent | Kind | Runs | Default model |
| --- | --- | --- | --- |
| `build`, `plan`, workspace agents with `mode: primary` | primary | conversations (picked in the composer); can also take a `task` | the one the conversation was prompted with |
| `general` (default `task` type), `explore` (read-only search), workspace agents with `mode: subagent` | subagent | `task` subagents only; listed for the model under "# Subagents" in the system prompt when `task` is offered | the parent's |
| workspace agents with `mode: all` or no `mode` (opencode's default for a user's agent) | all | both: picked in the composer and listed for delegation | as for each use |
| `title` | action | naming a new conversation | the cheapest priced model from the conversation's provider (the conversation's own model when it is free, as with local providers) |
| `compaction` | action | summarising a long conversation | the conversation's |

- An agent file with `disable: true` takes that agent away, a built-in of the same name included,
  except the action agents (`title`, `compaction`), which the engine needs: there it is a warning;
  `hidden: true` keeps it out of the composer while `task` can still run it. drift.json's
  `defaultAgent` names the agent a session created without one runs as (`Config::default_agent`;
  one that cannot run a conversation leaves `build`, and with `build` disabled the first visible agent
  that runs conversations, as opencode falls back); the import carries opencode's
  `default_agent` over. The composer still opens on the agent last picked.
- Settings > Prompts adds, deletes and turns off agents through `crates/drift-engine/src/config/agent_files.rs`,
  only ever in the user's `~/.config/drift/agents`: `POST /agents` writes `<name>.md` (description, `mode`,
  prompt; a name a file or a built-in already has is a 409), `POST /agents/{name}/disable` writes a
  `disable: true` file (refused for actions), and `DELETE /agents/{name}` removes the user's file, which
  deletes their agent or turns a disabled one back on. A file is never overwritten. Each agent in the
  workspace config carries its `source` (`builtin`, `bundle`, `user`, `workspace`), the last definition
  read winning, and `disabledAgents` lists what a file turned off and which kind of file did, so Settings
  offers Delete only for `user` agents, Turn off only for built-in and bundle ones, and Turn on only for
  the user's own disable files. A later definition (a workspace's file after the user's disable) brings
  the agent back and drops it from `disabledAgents`.
- Settings overrides are stored by the shell (`prompt_override`, key `agent:<name>`, value
  `{ model: "provider/model", prompt }`). The shell hands them to the engine with
  `Engine::set_agent_overrides` at startup and after every save or reset. An empty `model` means
  inherit and masks a pin from the agent's definition. `Engine::workspace_config` applies them over
  built-in and workspace definitions, so Settings wins. Overrides for unknown agents are ignored.
- A workspace `.drift/agents/<action>.md` customises that action; it never turns it into an agent
  that can hold a conversation. `task` refuses action agents as `subagent_type`.
- A worker's model is a user command's choice, else the `task` call's `model` (`provider/model`, which the
  catalog must have), else the agent's pin, else the parent's. Its reasoning level is the call's `effort`,
  else the agent's own `variant` (applied when its turn is planned), else the parent's; a level the model
  lacks runs at its default.
- A `task` call's `workdir` names a folder inside the workspace (or the worktree the conversation
  works in) for its worker, kept on the worker's session (`session.workdir`, migration 52, relative
  to where it works). It is the worker's `Context::workdir()` and `Plan::workdir`: commands start
  there, relative paths resolve from it, `grep` and `glob` search it by default and show paths
  relative to it, the environment block names it (and whether it is in a repository), and the
  AGENTS.md files between the workspace and it are added after the workspace's own. Permissions,
  undo and snapshots stay keyed to the workspace. A folder outside the workspace, or one that is
  not a folder, fails the call before anything launches.
- Actions are one request each (`session::oneshot`), text only. Tools stay defined, the
  workspace's MCP tools included, so a history with tool calls stays valid, but the request forbids
  calling them (`Request::no_tool_calls`: Anthropic, Bedrock and Vertex Claude
  `tool_choice: {type: none}`, Responses and Chat Completions `tool_choice: "none"`, Gemini `functionCallingConfig.mode: NONE`). A reply that still makes a
  call, or ends any way but a clean end of turn, is refused and nothing it said is used. A provider
  fault (overload, rate limit, a dropped connection) is retried with a turn's backoff and limits
  (`turn::Retry`), so a 529 during a turn does not fail its compaction outright and count toward
  the automatic switch-off. The timeout holds for each attempt.
- Titles: the first message becomes the title at once; the title model's answer replaces it in the
  background, only while the title is still that placeholder, so a rename wins. Any failure keeps
  the placeholder. A first message that is a slash command (`/audit high`) goes to the title model
  with the command's description, since alone it was named "Greeting".
- Reasoning is replayed as reasoning only to the model and account that produced it
  (`convert::Target`): the same catalog entry, or one that runs the same model, a mode and its base
  (`Catalog::same_model`: Claude Opus 5.5 and Claude Opus 5.5 Fast send one id). Any other model or
  account, an action's included, receives only the visible replies and tool history. Promoting old
  thoughts to assistant text can encourage the model to speak its reasoning, so incompatible reasoning
  is omitted from requests, never converted to text. Stored thoughts and signatures stay intact.
  A signed thought counts as finished even in a reply stopped later, since its signature arrives
  when the thought ends.
  Upstream [opencode #45401](https://github.com/anomalyco/opencode/pull/45401), merged August 26,
  preserves reasoning types across model switches, but its Anthropic adapter still converts unsigned
  reasoning to text as of October 20, 2026. Drift omits incompatible reasoning instead. Database
  examples contain reasoning-like ordinary text, but do not establish a preceding signature rejection.

#### Compaction

Nothing is deleted. A compaction appends two messages: a user boundary holding
`Part::Compaction { auto, tailFrom }` and an assistant message with `summary: true` holding the
summary. The UI draws them as its existing collapsible "Context compacted" divider.

- **Request view** (`session::compaction::view`): the latest *finished* summary as the opening user
  turn, then every message from `tailFrom` on, skipping older boundaries and summaries (the new
  summary covers them). A failed or aborted summary, or one without text, is ignored, so the
  previous view stands.
- **Summary prompt** (`config/prompts/compaction.txt`, after opencode v2's): goal, state including
  where the work stands in version control, at most 15 files that matter for what remains, open
  work with the user's unanswered requests verbatim, and costly details. It leaves out the system
  prompt, AGENTS.md and the environment, which the next request carries anyway, and updates an
  earlier summary instead of appending to it, so repeated compactions do not keep growing.
- **Publication**: the summary's text and its `done` state are one transaction
  (`Store::complete_summary`). If that write fails the summary is marked failed, no completion is
  published, and the error returns to the caller (counted against automatic compaction).
- **Tail**: whole turns from the end, at most 2 turns and `tail_budget` estimated tokens (4 chars a
  token): a quarter of the conversation's model's compaction point, held between 2k and 15k.
  opencode uses the same quarter with an 8k ceiling; Drift keeps the 15k it always kept for large
  windows, so long Claude sessions summarise no more of their recent history than before. A fixed
  15k let a 32k local model (compacting at 24k, about 4.6k of system prompt and tools) land back
  over its point after one step. The tail starts at a user message so tool calls stay with their
  results, and never reaches the first message: there is always something to summarise. When even the last turn is over budget
  (one prompt and hundreds of calls, the usual agent run), its newest steps are kept from a reply
  onwards (`split_turn`), as opencode does, and the rest of that turn is summarised. The turn's
  prompt then rides verbatim beside the summary in the opening user turn ("The request still being
  worked on, as the user wrote it"), so the user's words never survive only as the summary retells
  them. The request window loads that one prompt beside the tail (`Store::prompt_before`), not the
  turn between them, and a later compaction carries it into the next summary's input.
- **Summary request**, by the `compaction` agent's model and prompt (per-action models above), one
  of two shapes:
  - *Cached*: on the conversation's own model, when its last reply finished within five minutes
    (Anthropic's default cache lifetime, the shortest common one), and not after an overflow. The
    request is exactly the turn's next step (`Engine::step_request`: same system prompt, tools,
    reminders, reasoning, tool choice and cache key, all of which providers key their cache on) with
    the instructions as the last user message, so the whole history is read at the cached price,
    about a tenth of normal input. Calling a tool stays possible on the wire, since changing
    `tool_choice` would clear Anthropic's message cache, but a reply that calls one is refused.
    The summary then covers the kept tail too.
  - *Lean*: otherwise, or when the cached reply is unusable or too long. The previous summary and
    the history before the tail, no system prompt, images and PDFs as a one-line mention and each
    tool result cut to 2,000 characters, as opencode sends them; so is each string in a tool's
    input (a whole file given to `write`), and any text over 40,000 characters. Without that, one
    4.5 MB `write` in the summarised part made every summary as long as the request it replaces,
    and an overflowing turn ended after seven refused requests. If the provider says it is too
    long, the oldest fifth of its turns is dropped with a note, up to three times, but never the
    last turn: a summary of zero turns is never sent.
  The summary message is charged like a reply: its `usage` and `cost` are what its requests used,
  each priced on its model (a cached reply refused before the lean one is paid for too), so a
  long conversation's compaction no longer shows as free. The UI's cost total sums the messages'
  costs, since a session carries none of its own. Titles are still not charged: they have no message.
  Either way a provider fault is retried as a turn's is, and each retry is published as
  `session.retry` so the UI shows it rather than sitting on "compacting".
- **Triggers**
  - Automatic, before each request in a turn: when the last finished reply since the latest summary
    used at least `context - reply room` tokens (`Model::reply_room`: the output limit, else a
    quarter of the window, never more than half a known window nor 32k; a 4k local model therefore
    compacts at 3k, and a model listing an output limit as large as its window at half, not before
    every step). A request's `max_tokens` is held to the same half. When models.dev gives an input
    cap below the window (`limit.input`; gpt-5.4 takes 922k of its 1.05M), that cap less
    `min(reply room, 20k)` is the point instead (`Model::compaction_point`), so a long Codex session
    compacts before the provider refuses it. The user's compaction policy (`compactAt`, Settings >
    General) lowers that further and never raises it: `auto` (the default) stops at 400k, and below
    the first price tier a provider charges more past, less 20k; `later` keeps the window's own
    point; `earlier` takes half of `auto`'s point, at least 100k. A model's details sheet (from the
    model manager's sliders button, left of the visibility toggle) can set a size for that one
    model (`modelCompact`, by `provider/model`), offered
    only below its own point and kept at 100k or more (`compaction::chosen_cap`); a size it cannot
    take falls back to the policy. Every request rereads the whole conversation, so
    a 1M window filled to the brim costs several times what a 400k one does per step (Kyle's Opus
    sessions averaged 480k-token prompts), and Claude Code tunes the same per model
    (`autoCompactWindow: "auto"`). The engine resolves each model's point into the catalog it serves
    (`Limit::compact`, `Engine::catalog_view`) and publishes `catalog.updated` when it changes, so
    the UI's context meter uses the same sum (`contextStats` in `src/engine/store.ts`) and "until
    compaction" is where it happens. One attempt per step; a failure still lets the request go.
  - Overflow: a provider error recognised as too long (`llm::Error::is_context_overflow`, status
    400 or 413 plus each provider's wording), or a reply that stops because it filled the window
    (Anthropic `model_context_window_exceeded`, kept as an `error` message so it is never
    replayed), compacts and retries once per turn; a second overflow fails the turn. Once the
    compaction succeeds, a refused reply with no parts is deleted (`message.removed`), so a
    recovered overflow leaves no error in the transcript; a cut-off reply keeps its text. After
    three automatic compactions failed in a row the overflow is not summarised again: each try
    sends the whole conversation (five refused summaries once wrote 915k tokens each), so the
    refusal stands until a compaction succeeds. A compaction the user stopped is not counted.
  - Manual: `POST /sessions/{id}/compact` (`/compact`) runs as the session's job, 409 while a turn
    runs, cancelled by Stop. It runs on the model and level the composer shows (`{model, variant}`),
    which may not be the conversation's until the next prompt is sent, unless Settings pins a
    compaction model; the conversation's own choice is left as it was.
- **Off switch**: `GET`/`PUT /settings { autoCompact }`, stored in the engine's `setting` table,
  default on, shown in Settings > General. Three automatic failures in a row also stop it for that
  session until one succeeds, a manual one included; manual compaction always runs.
- **One-off requests are not cached**: a one-shot request (`OneShot`: lean summaries, titles) sets
  `Request::cache_conversation` off, so Anthropic and OpenRouter get no breakpoints in its
  messages. No later request starts the way it does, and writing the cache costs 1.25 times (or
  twice, for an hour) what reading the prompt plainly does.

#### Retries

- What retries is decided once, in `llm::Error::api`: statuses 408, 429, 500, 502, 503, 504 and
  529, and for an error that arrives inside a stream that began 200 OK, its type
  (`overloaded_error`, `rate_limit_error`, `api_error`, `server_error`, `rate_limit_exceeded`,
  `UNAVAILABLE`, `RESOURCE_EXHAUSTED`, ...). A gateway's numeric code inside a streamed error
  classifies as that status. Transport failures, including a stream cut short, retry too. A
  permanent fault never retries whatever its status: `insufficient_quota` (which OpenAI sends as
  429), `billing_hard_limit_reached`, `billing_not_active`, `access_terminated`.
- The wait is the provider's when it names one: `retry-after-ms`, else `retry-after` in seconds or
  as an HTTP date. A value too large to represent saturates rather than failing, so it reads as
  longer than any wait we accept. `x-should-retry` overrides the classification either way, except
  that it cannot make a permanent fault retryable. Otherwise the wait starts at 1s and doubles with
  20% jitter, capped at 60s after the jitter.
- A job (a turn, a compaction) runs as its own task; if it panics, the session is still released,
  its retry wait cleared and `idle` published.
- At most 8 retries per step (the count resets after a step succeeds). A provider asking for more
  than 10 minutes, as a spent quota does, is not waited on: the error stands.
- The SSE parser decodes UTF-8 across network reads: a character split between two reads is held
  until its last byte arrives (text and tool arguments alike), and only bytes that can never form
  a character become U+FFFD.
- Every provider, OAuth, catalog and MCP HTTP request goes through one shared client
  (`llm::http::client`): shared connection pool, 15 s connect timeout, TCP keepalive. A provider
  request whose response has not begun within 120 s fails as a transport error, and a stream with
  nothing at all (not even a ping or comment) for 900 s ends as a stalled stream; both retry like any
  transport failure. Reasoning models can think silently for many minutes, hence the long idle limit
  (opencode v2 settled on 15 minutes for the same reason); both limits are per route
  (`Timeouts::for_route`): local routes (`ollama`, `lmstudio`) wait 600 s for the response to begin,
  since loading a model or reading a long prompt on a CPU can take minutes, and
  drift.json `timeouts: { "<provider>": { "headersSeconds": n, "idleSeconds": n } }` sets any
  route's limits, applied when the turn plans and again if a retry switches its model. Stop ends a turn while its request is still being sent
  or waiting for the response to begin, not only once it streams. A body read whole rather than
  streamed (an error response, an OAuth token exchange) goes through `http::bounded_body`: at most
  64 KB and at most the idle limit (capped at 10 s), so an error that trickles in or never ends
  cannot hold the turn; whatever arrived is what the error says.
- Each wait publishes `session.retry { attempt, message, nextAt }`, which the UI draws as the retry
  notice with a model picker; `session.status running` follows when the wait ends. Stop ends a wait
  at once.
- Steering and queueing are the engine's. `POST /sessions/{id}/turns` on a session whose turn is
  running admits the prompt at once (durable, ordered by id, idempotent by `submissionId`) and
  returns 202; the turn takes it at its next model request, after the calls in flight finish, so
  their results come first in that request. Before a turn ends it checks, under the same lock that
  admission holds, for a prompt newer than the last one it answered; if there is one it carries on
  with a fresh step budget, otherwise it stops taking prompts, so none can land unanswered. A Stop
  still ends the turn; the steered prompt stays in the transcript for the next one. The shared
  system prompt tells every model family that such a message steers the task in progress and
  replaces it only when it clearly cancels it. A session held
  by a job that is not a turn (a compaction, an undo) makes the prompt wait up to 30 s and then
  start a turn of its own; past that it is 409 `busy`. A turn still planning (waiting on MCP
  servers, renewing a sign-in, running plugin prompt hooks) is not such a job: the prompt joins it
  the moment it starts taking prompts (`Turns::steerable`). Before this, a prompt or an answer sent
  in that window waited for the whole turn, often one a background result had just started, and
  showed "Sending..." for up to 30 s.
- A prompt may switch the model, agent or level mid-turn, as in opencode. It is admitted like any
  steered prompt, and admission writes its choice onto the session. Before every request the turn
  reads the session (`follow_session`) and, if the choice changed, rebuilds what it runs on: the
  model, provider and credential, the agent's tools and system prompt, and the level.
  The conversation carries on as the new choice from that request; the prompt cache is lost. A
  model is checked when the prompt is sent (unknown model, no credentials: the sender gets the
  error); one that fails later pauses the turn with the reason. The prompt's files are judged
  against the model the next request runs on. Anthropic quietly drops thinking for a request
  that turns it on mid tool loop, so a level change there takes full effect on the next turn. The
  newest prompt always decides; the composer's own unsent pick changes nothing until it is sent.
  (A durable queue that gave such prompts a turn of their own was removed; migration 19 drops its
  table.)
- A turn has no step limit: long-running agents carry on until they finish, are stopped, or loop.
  (A `steps` limit, default 200, was removed because it cut long agent runs short; an old
  `limits.steps` in drift.json or `steps:` in agent front matter is ignored, and the shell drops a
  `steps` field from stored agent overrides when it opens the store.)
- Loop limits (`config::Limits`, drift.json `limits: { repeats, polls }`, later files override
  field by field):
  - `repeats` (default 3): steps in a row whose calls, inputs and results are all identical. A
    different result is progress, so a poll whose answer changes never counts. A result's images
    are part of it, compared by content hash, so screenshots of a changing screen under the same
    caption are progress too. The step after it
    trips is a wrap-up (`WrapUp`): tools are off for it (`no_tool_calls`) and a reminder asks the
    model to say the turn stops, summarise what it found and did, and list what is undone. Early
    reads do not start on that reply, and a call the model makes anyway (a local server may ignore
    `tool_choice: none`) is closed unrun. The reply ends `limit` (`Ending::Limit`; migration 32
    swaps the `ending` column to widen its CHECK, keeping every stored value). A conversation then
    pauses with the reason; a subagent ends on that reply, and its parent gets the write-up as an
    `incomplete` result (the task fails, saying it kept repeating), never as a finished answer.
  - `polls` (default 30): the same for repeated steps that wait or watch on purpose: a shell
    command that sleeps (`sleep`, `Start-Sleep`, `timeout`, `wait`, `watch`), a tool asked to wait
    (`action: "wait"`, as `process` takes, or a `wait_seconds` above 0, as `task_output` takes),
    or a call that returns an image, such as a screenshot of something still loading. Images from
    `read` and `webfetch` are files and pages that do not change by waiting, so they keep the
    `repeats` limit. Deliberate polling is not taken for a loop.
  - A pause is a reply-less message with status `paused` and the reason in `error`; it is never
    replayed to the model, the UI draws it as a quiet interruption line with the reason, a subagent
    that pauses reports it to its parent as a failure with that reason, and the next message
    carries on.
- `POST /sessions/{id}/retry { model }` moves a waiting turn onto another model: 409 when nothing is
  waiting, 400/401 when the model or its credential is unusable (checked before the turn is told).
  The turn retries immediately on the new model, rebuilds its tools and prompt for that model's
  profile, and the session keeps the model for later turns.

#### Shell time limit

- A shell call runs for the model's explicit `timeout` if it gives one (capped at 24 hours, the
  Settings ceiling), otherwise for the user's Settings value (Settings > Execution). "No
  timeout" means none. Until the shell reports the setting the engine uses two minutes.
- While commands move to the background at the limit, a conversation's `timeout` can only shorten
  it, since the exit wakes the conversation later. A subagent's background commands stop with its
  run and nothing wakes it, so it may ask for up to an hour (`WORKER_TIMEOUT`). A `timeout` cut to
  the limit is said in the moved-to-background note. A subagent's `process` wait goes to an hour too
  (`Context::wait_cap`); a conversation keeps 10 minutes.
- The shell pushes the value with `Engine::set_shell_timeout` at startup and on every change; it
  applies to calls that start afterwards.
- The limit is in the call's metadata (`shellTimeoutMs`) from the moment it starts running
  (`Tool::running_metadata`), so the UI's badge shows it. A command stopped by its limit returns its
  partial output with `timedOut: true` and fails the call (`Tool::failed`); its process tree is
  killed either way.

#### Runtime snapshots

- A turn runs on what it was admitted with, its `Plan`: the workspace config (agents, skills,
  commands, permission policy, limits, formatters, route timeouts) read once, the model and
  provider, and its offer. The offer holds the tool objects themselves, not names: each MCP tool
  holds its server's client, so a server disconnected, replaced or reloaded while the turn runs
  keeps serving that turn's calls, and its client closes when the last turn holding it ends
  (`RunningService` cancels on drop). Calls resolve tools only from the offer.
- Tools that read config at call time (`skill`, `task`'s agent lookup) read the turn's snapshot
  through `Context::config`, never the files as they are now. The snapshot holds each skill's
  SKILL.md body as read with the config, so `skill` returns the instructions the turn was offered
  even if the file is rewritten while it runs; files a skill points to are read when used.
- Changes made meanwhile (a `drift.json` edit, Settings agent overrides, an MCP server connected or
  dropped) reach the next turn; an idle session picks them up when its next turn is admitted. Steered
  prompts join the running turn and its snapshot. A queued background worker keeps the snapshot it
  was admitted with, MCP clients included, until it runs. A user switching a waiting retry to another
  model rebuilds only the offer for that model's profile.
- Engine actions outside turns (titles, compaction summaries) make their own snapshot when
  they start.

#### Cloud routes

- Bedrock (`amazon-bedrock`) and Vertex (`google-vertex`, `google-vertex-anthropic`) find their
  own credentials, as the AWS CLI and Google client libraries do, each time a request is sent; the
  engine records only that some exist (`Credential::Ambient`, never stored), so the provider shows
  as connected from the environment. A cloud route's variables are never taken for an API key.
- Bedrock: a key saved in Settings, or `AWS_BEARER_TOKEN_BEDROCK`, is a Bedrock API key sent as a
  bearer token. Otherwise `AWS_ACCESS_KEY_ID`/`AWS_SECRET_ACCESS_KEY` (and `AWS_SESSION_TOKEN`), else
  the `AWS_PROFILE` (or `default`) section of the shared credentials file, sign the request with
  SigV4 (`llm::aws`, ring's HMAC-SHA256; the path is encoded once on the wire and again for the
  signature, which model ids with `:` need). Region: `AWS_REGION`, `AWS_DEFAULT_REGION`, the
  profile's `region`, else us-east-1. Requests go to `invoke-with-response-stream` with the Anthropic
  Messages body (no `model`, `anthropic_version: bedrock-2023-05-31`, cache breakpoints kept); the
  reply is AWS event-stream framing (`llm::eventstream`, CRC32-checked), each `chunk` an Anthropic
  stream event in base64. Exception frames (`:exception-type`) and error frames (`:error-code`,
  `:error-message`) end the stream with their reason; a frame of a kind this route does not know is
  a broken stream, never skipped. Each fault takes the status it stands for (throttling 429,
  service unavailable and model not ready 503, internal server and model stream errors 500, model
  timeout 504, validation 400), unless the response or the model gave one: a model stream error's
  `originalStatusCode` and `originalMessage` are kept, as is an HTTP error's status, with its kind
  from `x-amzn-ErrorType` and its retry headers. Access denied and bad or expired keys are
  unauthenticated. Only Claude models (`anthropic.` ids and inference profiles) are
  offered. SSO, `credential_process` and instance metadata are not read.
- Vertex: `GOOGLE_APPLICATION_CREDENTIALS`, else gcloud's application-default file. A service
  account key signs an RS256 assertion (ring) for a cloud-platform token; user credentials refresh
  theirs. The token is cached per credentials path and a hash of the file's contents, until five
  minutes before it expires, so rewritten credentials at the same path mint a new one. One exchange
  runs at a time; requests arriving meanwhile wait for it and use its token. The exchange is bounded
  by the route's time limits and its body read is bounded; refused credentials (`invalid_grant`,
  `invalid_client`, 401, 403) are unauthenticated, while Google's own trouble (429, 5xx) is a
  retryable error that keeps its `retry-after`. Project:
  `GOOGLE_VERTEX_PROJECT`, `GOOGLE_CLOUD_PROJECT`, then the file's `project_id` or
  `quota_project_id`; location: `GOOGLE_VERTEX_LOCATION`, `GOOGLE_CLOUD_LOCATION`, else `global`
  (whose host has no region). Claude models go to Anthropic's publisher (`streamRawPredict`, body
  with `anthropic_version: vertex-2023-10-16`), Gemini models to Google's
  (`streamGenerateContent?alt=sse`); both reuse their adapter's stream reading. Workload identity
  and the metadata server are not used.
- Both are verified against local stand-ins (signed path and headers, event-stream and SSE replies,
  token exchange and caching), not live accounts. xAI and Z.ai are OpenAI-compatible presets over
  the generic adapter, covered by its tests.

#### Async questions

- `question` defaults to `async: true`: the call registers the request and returns its id at once,
  and the turn carries on with what does not depend on the answer. `async: false` waits in the call
  as before. A subagent's question always waits, since its turn would end before a late answer
  could reach anyone.
- An answer (`POST /questions/{id}/reply`, or `question.reply` on the socket) is written as its own
  user message holding a `clarification` part (header, question and answers per item; the model reads
  it as a `<question-answer>` block, the UI as its Answered row), with submission id `answer:<id>`.
  It goes through the same admission as any prompt: it joins a running turn at its next request, or
  starts one if the session is idle. If the session has been stopped since the question was asked
  (its durable Stop count moved), or another job holds it past the queue wait, the answer is only
  saved, starting nothing; the next turn reads it. Held worker results ride along like with any
  prompt.
- The card closes only after the answer is saved; a failed save (no model, no credentials) leaves it
  pending and answerable, and the route returns the error. Declining closes the card and says nothing.
- Decisions on one question take turns: answering and declining hold a per-request lock and check the
  card is still pending after taking it, so an answer and a dismissal racing never both go through.
  The loser sees the winner: a dismissal after a saved answer is 409, an answer after a dismissal 404.
- Whether an answer already landed is read from the store, not from memory: the submission id is
  checked inside the admission's own write, so two identical answers racing write one message and
  both succeed, and a different answer under the same id is 409 with nothing written. Once the card
  is gone (settled, or the engine restarted) a resent answer is compared with the saved
  `clarification` part: the same answer is accepted, any other answer or a dismissal is 409.
- A `question.reply` sent on the socket is answered on that socket with a `question.result` control
  frame (`requestId`, `ok`, and the same `error` body the HTTP route would return). It carries no
  `seq`; clients that reply over HTTP ignore it.
- Pending questions live in the engine process: a restart drops unanswered cards, never a saved
  answer. Deleting a session drops its async questions.
- A prompt sent through the API carries text and files only: `task_result`, `clarification`, `nudge`,
  tool and other engine parts are refused with 400, so a client cannot forge a worker result or an answer.
- The orchestrator is driven by the engine (`session/drive.rs`). When a top-level orchestrator
  turn's last reply is clean and its final `<orchestrator_status>` says `working` (or there is none),
  `carries_on` admits a `nudge` prompt under the steering lock and the turn goes on, as for a steered
  prompt. `done`, `blocked`, a failed or cut-off reply, a Stop, a command's turn-only agent, or
  `drive::MAX_ROUNDS` (30) nudges since the user's newest text or file prompt
  (`Store::nudges_since_prompt`) end it. The count lives in the transcript, so a restart keeps it.
  `working` while a background subagent or process the session started is still running also ends
  the turn without a nudge (`Engine::background_running`): the result wakes it as a prompt. Before
  this, a session reviewed on 2026-10-15 spent 17 nudges, each a request at about 280k tokens, only
  to wait ten minutes in `task_output` and report "still running", and the waits used up nudges
  meant for real work.
- A `task_output` or `process wait` call ends early when a message arrives in its conversation (a
  steer, another worker's result, a process's end; `session::arrivals`), so the model reads it at
  once instead of after a wait of up to ten minutes.
- A stored part this build cannot parse (imported by `drift-migrate`, or written by a newer Drift)
  loads as `unknown` with its stored JSON in `raw` (`Part::from_stored`), instead of failing the
  whole conversation's read. It is never sent to a model, counts nothing toward compaction, and is
  written back and copied into forks byte for byte (`Part::stored`). The UI keeps it out of the
  transcript and the composer history, carrying `raw` as `metadata.driftUnknownPart` for export.
  Stored parts are always JSON: the `callId` index reads every row with `json_extract`. A row
  that happens to parse as a native part is that part, so an importer wraps what it keeps raw (see
  "Importing opencode conversations").

#### Undo and redo

- Every writing call records what it changed as `metadata.changes: [{path, before, after}]`, blobs
  in a shadow git dir under the data dir (`session::changes`). File tools name their paths
  (`Tool::touches`), so exactly those files are recorded before and after the call, after
  formatters run. A shell command can change anything, so the tree (the workspace's `.gitignore`
  applies) is compared just before and after it, unless the line only reads (`command::reads_only`:
  every command a known reader such as `git status`, `git branch -a`, `ls`, `rg`, `sort`, `jq`,
  `sleep`, `Get-Content`, a shell builtin like `export` or `test` that ends with the shell, or any
  program asked only for `--version` or `--help`; nothing hidden, no redirection or argument that
  writes, such as `sort -o`, `fd -x` or `uniq in out`), which is neither captured nor waited for like a write
  (`Tool::call_mutates`). That comparison shows what changed, not who changed
  it: the user, an editor or another session may have written during the command. Those changes are
  recorded with `observed: true`, and undo and redo never apply them; they are listed as
  `unattributed` and shown in their own notice. A path whose recorded history includes any observed
  change is left alone as a whole. A call whose files cannot be recorded does not run.
- A finished `edit`, `write` or `apply_patch` call with no `changes` at all (only imported
  conversations have those; a native call always records, even an empty list) cannot be undone.
  Undo and redo name its files in `unrecorded`, shown in their own notice, rather than pass over
  them silently (`revert::written_without_record`).
- A record that fails after the call (`record_call`) is never dropped. For a file tool the named
  files go back to their recorded before state, the call fails, and its result says so; any file
  that could not be put back is listed in `metadata.unrecorded` with the reason in
  `metadata.historyError`. A shell command's tree cannot be put back, so its result and
  `historyError` say undo cannot restore what it changed.
- The shadow repo stores exact bytes. Its `info/attributes` (which outranks every in-tree
  `.gitattributes`) unsets `text`, `eol`, `filter`, `ident` and `working-tree-encoding`, so a CRLF
  file under `* text=auto` or a file with a clean filter is stored as it is on disk and compares
  equal to what undo hashes with `--no-filters`. Repos made before the rule get it on their next
  capture, and their index is dropped then so no cached converted entry survives.
- A named file's blob is hashed and stored in-process (`snapshot::blob`): the SHA-1 of
  `blob <len>\0<bytes>`, written zlib-deflated as a loose object, exactly what
  `git hash-object -w --no-filters` writes. Launching git took about 40ms a call on Windows, and a
  write or edit records its file before and after, so a run of sequential writes paid it twice
  per call; a 30-write run dropped from about 3.8s to 1.3s. Git itself still builds trees, diffs and
  reads blobs back for undo. What remains of a write is the file swap (`tool::stage`), whose
  2 to 50ms is the filesystem and on-access scanning; its three store records cost about 0.05ms each.
- Cost, measured with `session::snapshot::tests::capture_cost` (release build, Windows): a first
  capture of 5,000 1 KB files takes 2.1 s; an unchanged one about 90 ms, of which the size walk is
  13 ms. This repository (7,161 tracked files) takes about 190 ms unchanged, 70 ms of it the size
  walk. Git's stat cache already makes an unchanged capture cheap, and `core.untrackedCache`
  measured no better. A git repository's first capture, seeded from its index, takes 0.45 s for
  this repository and 0.40 s for opencode's 6,302 files, where an unseeded one hashes everything
  (about 2 s per 5,000 files). Seeding is only as good as the repository's own index: in a fresh
  clone whose index is no newer than its files, every entry is racily clean and gets hashed again
  (3.7 s for that clone before its first `git status`). Within one step, a whole-tree call (a writing shell line, a writing MCP tool)
  starts from the tree the step's previous whole-tree call ended on, so a run of n such calls takes
  n + 1 captures, not 2n. That reuse is safe only because a tree capture's changes are all
  observed, never undone: anything edited in the gap lands, still observed, in the next call's
  record, where before it was recorded nowhere. A file tool's capture records undoable changes, so
  its write breaks the chain (the next command captures afresh, or the file tool's write would be
  taken as observed and its undo lost), and the chain never crosses steps.
- Whole-tree captures are cut to what changed (`snapshot::capture`). In a repository one
  `git status --porcelain -uall` finds changed and untracked files in a single walk; each new tree is
  committed as the shadow repo's HEAD so that listing names only what changed since, not every file.
  On a 139,000-file Unreal checkout that walk is 335 ms where `diff-files` and `ls-files --others`
  took 870 ms (the latter runs without Git for Windows' fscache). With nothing found, `add` is
  skipped; when the shadow index is also as it was when its last tree was written, that tree is
  reused without `write-tree`, and two equal trees skip `diff-tree`. Captures serialize on the shadow index, so one that began after a
  caller asked already holds everything that caller would see and is shared with it instead of run
  again. Shadow-repo git runs `<arch>\bin\git.exe` directly rather than through Git for Windows'
  `cmd\git.exe` launcher (`platform::process::plumbing_git`), which nearly doubled each call's
  start; git in the user's own repository keeps the launcher, whose PATH its filters and helpers need.
  Measured in a 7,000-file repository: a writing shell step's overhead went from about 600ms to 270ms,
  and to about 100ms for a command whose writes are all ignored (a build or a test run); eight agents
  running commands at once paid 64 captures with 17 real ones.
- Undo and redo stop a running turn first (as Stop's first press does, `Engine::stop_turn`) and wait
  up to 15 s for it to end, then go ahead; only a job that does not stop in time makes them 409
  `busy`. Workers launched in earlier turns run on. Those an undo hides (their `task` call is in a
  hidden message) are stopped and marked delivered, so their results never arrive, late or owed; a
  redo shows them stopped and never restarts them (`Engine::drop_workers_from`). A result that came
  in while the session was held is offered again once it is free.
- `POST /sessions/{id}/revert { messageId }` takes a prompt the user sent or a compaction's boundary
  (undoing a compaction brings the history it summarised back into view). It hides that message and
  everything after it (`session.revert.messageId`, the UI filters) and puts each file the hidden
  turns changed, subagents included, back to
  its state before the first of those changes. Only if the file still holds what the session last
  wrote: anything changed since is kept, never overwritten, and listed (`kept`, shown as a notice).
  No other file is read or rewritten. Calling revert again moves the point: back undoes the range
  in between, forward redoes it, with the same check.
- `{ keepFiles: true }` (Shift-click on a prompt's undo button) moves only the conversation and
  leaves every file as it is, to get back to earlier context without losing work. The marker then
  records where the files stand (`Revert::files`: as the conversation left them, or put back to
  before another prompt by an earlier undo); a later ordinary undo and a redo move the files from
  there, so they never undo a range twice. When the next prompt commits it, the dropped turns'
  changes stay on disk.
- An undo or redo is all or nothing. Each file goes through the staged writer; if one cannot be
  written (on Windows, a program holding it open without delete sharing is enough), the files this
  call already changed are put back, newest first, to what they held before it, the conversation is
  not marked, and the error says so or names any file that could not be put back. The journal of
  applied files is kept until the undo point is saved: if that save fails, the files go back the
  same way, so files and history never disagree. A retry then finds every file as the session left
  it, so none is wrongly reported as kept.
- An undo reads only the span it moves, from the undo point on in the conversation and each of its
  workers, never whole transcripts, and reads every file's recorded bytes from one
  `git cat-file --batch` per history store. Before, an undo in Ona's coordinator (369 workers, 567
  MB of parts) read every transcript twice, about 4 s even when nothing changed, and started one
  git process per file, 30 to 150 ms each on Windows.
- `POST /sessions/{id}/unrevert` redoes the hidden range the same way and clears the marker.
- Calls are replayed in the order their writes finished: each record carries `at`, a time-ordered
  stamp taken once the call's writes (and formatters) are done, so two workers that start in one
  order and write in the other are still undone as they happened. Records made before `at` use
  their message's id.
- Changes merge by canonical physical path, using the same case-folded identity as writer
  reservations on Windows. Different workspace owners and relative names can therefore form one
  chronological chain. A session that writes `repo/sub/a.txt` as A -> B, moves to `repo/sub`, then
  writes the same file as B -> C undoes directly to A and redoes directly to C. Each change's
  `before` must equal the previous one's `after`; a gap marks the entire chain broken and the
  file is kept in both directions, rather than partly restoring one workspace's segment.
- The shadow repo is one per workspace, shared by every session and subagent in it, so creating it
  and every index operation (tree captures, prunes) hold a per-workspace lock.
- History belongs to the workspace, not its path: the repo is named for the workspace id
  (`Snapshots::bind`, taking over a repo kept under the old path-derived name once), and every
  recorded call stores its `owner` workspace id beside its changes. Physical paths are resolved
  from those owners' current directories. A merged chain retains separate snapshot owners for its
  first `before` and final `after` endpoints. Undo reads the original bytes from the first owner's
  repository; redo reads the final bytes from the last owner's repository. Rollback retains the
  expected endpoint's repository too, so a failed marker save can restore the previous bytes even
  when the endpoints live in different repositories. Different physical files stay separate after
  a session move. Records older than `owner` use the session's workspace; a change whose owning
  workspace no longer exists is kept and reported.
- Files over 10 MB are never copied into it: a file tool refuses to change one, or to write
  content that would make one (`edit`, `write` and `apply_patch` check the prepared bytes before
  anything changes), since the change could not be undone, and tree captures leave them out through the shadow repo's own exclude file
  (the workspace's `.gitignore` is untouched). Exclusion only stops untracked files, so each capture
  also removes oversized paths from the shadow index before adding: a file recorded while small that
  grows past the limit never enters the object store. Each capture carries the oversized paths it
  left out with their size and mtime, and a path oversized on either side of a comparison is
  reported in `metadata.unrecorded`, never as a deletion or creation, so undo cannot delete a large
  file or restore a stale small copy over it. An oversized file left untouched is not reported.
- Retention: `Engine::maintain` runs at startup and every six hours while the engine is up (it
  holds only a weak reference, so it never keeps an engine alive). Each pass, `prune_snapshots`
  pins every blob a stored call's `changes` refers to (archived sessions included), grouped by the
  owner recorded with it, under a private ref in that owner's repo and prunes the rest (the rows are
  read under the database lock with a SQL filter; their JSON is parsed after it is released), sparing objects younger than two hours so a capture in flight keeps its
  blobs; tree captures are transient and go too. The same pass deletes spooled shell output older
  than seven days.
- Nothing is deleted while undone. The next prompt commits the undo: the hidden messages and their
  submission records are deleted in the same transaction that records the prompt, each announced
  as `message.removed`, and the files stay as the undo left them. `/compact` commits it the same
  way (`Store::commit_revert`) before summarising, so the summary covers only what is visible.
- Both hold the session like a turn (409 while one runs). While undone, a fork copies only the
  visible part and a branch draft reads only the visible part.
- There is no session-wide diff endpoint: nothing consumes one. Per-call diffs travel in tool
  metadata.

- `GET /sessions/{id}/review/{message}` reports the turn a prompt started as undo sees it
  (`session::review`): the recorded calls of the session and its subagents up to the next
  prompt fold into one change per file, and each side is read from its snapshot owner's
  shadow store. The workspace routes run the workspace's own git: `diff-index` against `HEAD`
  or the merge-base plus `ls-files --others` for the working tree, `diff-tree` against the
  first parent for a commit. A target that starts with `-` or does not resolve to a commit is
  refused before git sees it. Every file carries both versions merged line by line (` `, `+`,
  `-` prefixes, so the panel folds unchanged runs itself) unless a side is binary, over 1 MB
  or no longer recorded; a review lists at most 300 files and counts the rest.

#### Background-worker implementation

RE evidence, exact binary offsets, selection paths and the acceptance matrix are
in [Claude async workers](research/claude-async-workers.md). It extends the earlier
child-runner trace. The installed 2.1.85 binary has both sync and async Agent paths;
its fork-mode helper is compiled off. Skill `context: fork` selects another context
and is synchronous there. Neither the word workflow nor fork in chat selects a
runner. Current Claude documentation has additional version-specific defaults;
Drift uses the explicit contract below rather than copying hidden feature gates.

1. **Resolve execution mode once.** Extend `task` with optional `run_in_background`.
   Explicit true/false wins; omission uses the selected agent's configured execution
   default or foreground. Store mode and reason. One typed resolver serves all
   worker-producing entrypoints. Context inheritance and independent conversation
   branching do not force async. A disabled async feature rejects an explicit
   background request clearly. No prose/XML-like keyword detection or model-ID
   heuristics. Skill loading remains inline unless metadata explicitly requests a job.
2. **Admit then launch.** Foreground continues to await its compact result. Background
   commits a hidden job/child identity and returns a launch receipt without waiting
   for completion. Receipt means queued/running, never completed. Repeated delivery
   of the originating admitted call resolves to the same job.
3. **Supervise in the engine.** Use the same runner/adapters with a bounded Tokio
   worker queue/semaphore, loop limits, usage and cancellation. Workers outlive the
   launching tool future and UI view. Main and several independent workers can
   make progress concurrently; no second model runtime or external engine process.
4. **Deliver results at safe boundaries.** Commit completed/failed/cancelled result
   and a unique pending notification together. Attach ready results once to durable
   parent context with engine-origin provenance. Keep the launch tool result as
   launched; never overwrite it or create a second result for the same call.
   Group ready completions. Active parents consume them between provider steps;
   idle follow-up is serialized under the delegation's continuation policy.
5. **Distinguish idle from Stop.** A normal parent turn ending does not stop async
   work. Explicit session Stop cancels owned workers even when the parent is idle.
   Individual worker Stop affects only that worker. Cancel generations suppress
   late continuation, and shell descendants follow existing process-tree cleanup.
   A user-created branch is not owned by this cancellation scope.
6. **Keep permissions attributed.** Worker requests appear under their owning parent
   with job/call identity. Only user approval unblocks the specific request. A main
   or sibling agent's message is not permission. Pin agent/model/tools/config at
   launch and keep no nested delegation. Ordinary workers start from a complete
   prompt; full-context worker forks can follow bounded/active fork implementation.
7. **Expose job state without polling.** Add the task query/abort routes above and
   lifecycle events through generated OpenAPI. Parent-scoped `task_output` returns
   current state/result without blocking by default; explicit wait is bounded.
   `task_stop` cancels one owned worker. Passive completion notification is normal;
   the model must not repeatedly sleep/poll or invent results before it arrives.
8. **Recover without rerunning effects.** Persist terminal results and undelivered
   notifications. On process restart mark nonterminal jobs interrupted; never
   automatically rerun provider calls or external mutations. Explicit resume, when
   added, uses a new job-run identity. Reconnect hydrates jobs/asks rather than
   starting execution. Old view generations cannot land stale progress/results.
9. **Retain history without sidebar clutter.** Completed workers leave active
   indicators. Their compact result and inspectable child transcript stay in the
   parent's task history, subject to retention. Parent compaction carries outstanding
   job IDs and delivery state, not every worker transcript.

What is built (`session::tasks`, `store::tasks`, `tool::task`):

- Every `task` call is a row in `task` (migration 9), unique per parent session and call id. It
  records owner, worker session, agent, `mode` and `reason`, `state` (`queued`, `running`,
  `replied`, `failed`, `stopped`, `interrupted`), the result text, whether the parent has it
  (`delivered`) and the owner's Stop count at launch (`generation`, migration 10).
- Identity: `Store::launch_task` creates the row and its hidden child session in one transaction,
  or returns the pair the call already made. A repeated call creates nothing and gets what it
  launched in its own mode: a background receipt, or the foreground result once that worker ends.
- `resolve_mode(explicit, agent default, enabled)`: `run_in_background` if given, else the
  agent's front matter `background: true|false`, else foreground. With the Settings switch off
  (`backgroundTasks`, on by default) an explicit request fails the call with the reason and an
  agent default falls back to foreground, recorded as `background turned off`.
- Admission (`Engine::admit_worker`): each worker gets its own cancellation token, registered
  before it is planned or queued; a background worker's descends from its owner's scope, a
  foreground one's from the launching call. The worker's turn is planned then, under that token:
  session, workspace, config (agent prompt, policy, limits, formatters), model, provider and the
  offered tools and system prompt are fixed in the `Plan`. A queued worker runs on that plan; when
  it starts (`submit_planned`) only the credential is looked up again, and a session that moved
  workspace fails it (`TurnError::Moved`) instead of quietly re-planning.
- Foreground: runs to its end within the call (`Task` stops itself, so a Stop waits for the worker
  to wind down and be recorded), and its result is the call's result.
- Background: the call returns a receipt at once (`outcome: launched`). The worker waits for a
  slot or its token, whichever comes first, and checks its token again after getting a slot,
  before it is marked running. Settings > Execution sets the slot count (`backgroundTaskLimit`,
  1 to 64, default 4; the picker steps by one to 16, then 24, 32, 48 and 64). Raising it starts queued workers at once; lowering it never stops a
  running one, and its slots are taken back as running workers finish. Its turn's abort token descends from the
  worker's, so Stop reaches it while queued, starting (before its turn claims the session),
  planning and running.
- Tags: `task` takes `tags` (trimmed, lowercased, each once), kept in the task row's `tags` column
  (migration 57) and on `TaskRecord`. Settings > Execution > Subagents per tag sets a cap per tag
  (`taskTagLimits`, 1 to 64 each, names unique ignoring case and surrounding spaces; a PUT
  replaces the map, and a tag without one is unlimited).
  `Workers::take_tags` waits until every tag of the worker is under its cap and then counts it in
  until the worker ends (`TagSlots` lets go on drop and wakes the waiters through a `Notify`, as
  does saving new caps). A background worker takes its tags before a shared slot, so one waiting on
  its tag never holds a slot; a tagged worker in front is recorded `queued` and waits the same way
  before it is marked running, and Stop reaches it while it waits. A subagent's own subagents run
  in front, so one sharing a tag its running ancestor holds runs under that slot
  (`tags_to_take`) instead of waiting on it forever. `task`'s description of `tags`
  names the caps set, so the model knows which tags matter.
- Waiting on a command without a slot: a background worker's `bash` call may set `wake: true`
  with `background: true` (the field is offered only to background subagents). When its turn
  replies and such a command still runs, the worker gives back its slot and tag caps (`Hold`
  drops), stops its other commands and browsers, and is marked `waiting` (migration 58 widens the
  state check; waiting counts as live everywhere queued and running do). It sleeps until the first
  such command ends (`session/tasks/waiting.rs`, `wait_on`), takes a slot again, and runs a new
  turn on a prompt holding the `process_exit` parts, so it reads how the command ended and goes
  on. Stop reaches it while it waits and ends the command. A waiting task is not a result; a
  restart queues it again like a running one (its command ended with Drift). The dock lists it with queued work as
  "waiting on a command". Built for test queues and long jobs: a subagent submits, starts a
  blocking wait with `wake`, and ends its turn instead of holding a slot while it polls.
- Keep busy: `session.keep_busy` (migration 59, 0 to 64, 0 off, `keepBusy` on
  `PATCH /sessions/{id}`, set with `/busy <count|off>`) is how many background workers the
  conversation wants working. When fewer are running or queued, Drift tells it: a delivered result
  carries a `nudge` part with the count after its `task_result`, and when a worker starts waiting
  or the value is set while the conversation is idle, a `nudge` prompt alone starts a turn
  (`nudge_busy`, steer-free, fenced by the owner's Stop count). The note asks the model to start
  more from its backlog or say in one line why nothing can start. It is said at most once every
  10 minutes per conversation (`BUSY_EVERY`, in memory), since workers cycling through waits would
  otherwise add it to nearly every result; setting the count again says it at once.
- Moving work between the front and the background (`session/front.rs`), for a command run in
  front by mistake, or to steer or ask while it runs. A foreground `bash` call, and a foreground
  `task` call of a conversation's own (a subagent's subagents stay in front), register as movable
  while they run (`Fronts::movable`); `POST /sessions/{id}/calls/{call}/background` (409 when
  background work is off in Settings, 404 when the call is not running) cancels their `moved`
  token. The command goes on as a background process and the call returns saying the user moved
  it; the task's record turns `background` with reason "moved to the background by the user", its
  worker runs on (`tasks::in_front` drives it in its own task, so the call can let go of it) and
  its result is delivered as any background result is. `POST /sessions/{id}/front {processId |
  taskId}` works the other way while a turn runs (409 when idle): before each step
  (`wait_in_front`, every 250 ms) the turn waits until the command has ended, its end steered in as
  a `process_exit` part and claimed so it is not also told as a prompt of its own, or until the
  subagent has ended and its result reached the turn or is held. A Stop or the turn ending drops
  the waits. The tool row's header has the button (To background on a running command or
  subagent, To front on one in the background while the conversation works), and the dock's rows
  have To front.
- Handing a result over is claimed and transactional. A claim (`Workers::claim`, in memory: the
  engine, or one call of the parent's) gives one path at a time the right to attach the result.
  `delivered` is set only in the same SQLite write that saves what carries it: the prompt
  (`Store::admit_delivering`) or the call's result (`Store::save_part_delivering`, via
  `settle_delivering`). A tool marks its output with `metadata.delivers`, honoured only if that
  call holds the claim. When a call's claim is released (at the end of every call, and when a turn
  job ends) a background result still owed goes out automatically, so a call whose result failed to
  save leaves it owed, not lost.
- Automatic delivery: a replied or failed background result is submitted to the parent as an
  engine-origin prompt holding a `task_result` part (`<task-result id= description= outcome=>` for
  the model; synthetic text in the UI) with submission id `task:<id>`. A running parent takes it at
  its next request (steering); an idle one starts a turn for it. Stopped and interrupted workers
  only ever steer into a running turn (`Admission::steer_only`). `task_output` claims the task while
  it waits, so a result finishing meanwhile comes back as its output and not also as a message; one
  already being delivered is reported as arriving, without its text.
- Stop fencing: every Stop takes the workers' owner lock, bumps the owner's durable Stop count
  (`stop_generation` table), cancels the owner's scope, the running turn, and for a worker's own
  transcript that worker. The last check before any prompt is written (`admit_fenced`) runs under
  the same lock, so a prompt lands wholly before a Stop or not at all. A delivery carries the
  owner's scope from the launch's generation as its parent token through every wait (a job holding
  the session, planning, credential refresh) and into that final check.
- Retry while running: a delivery that cannot be admitted stays owed and records why
  (`deliveryError`, migration 13, shown in the tasks dock; cleared when it is handed over or held).
  `Engine::retry_deliveries` tries owed results again, once each, when the parent's job ends
  (`spawn_job` cleanup, after the session is idle) and on repairs: an API key or sign-in saved, the
  session's model or agent changed (`PATCH /sessions/{id}`), Settings agent overrides pushed. A
  wait for a busy parent (`QUEUE_WAIT`) ending in `Busy` is retried by the first; a missing model,
  credential or workspace by the second. Nothing retries on a timer, so a permanent failure stays
  owed without a loop. Readiness and claims are coordinated: a trigger that finds the result
  claimed marks the claim, and the attempt holding it tries once more when it lets go, so an idle
  transition racing a failing attempt is never lost. Two automatic attempts never run at once.
- Held results: a result Stop keeps from waking its parent (launched before the owner's latest
  Stop, or a stopped or interrupted worker with no turn running to take it) is not marked
  delivered. It is marked `held` (migration 12) and stays owed: automatic delivery and restart
  recovery skip it, so it never wakes the parent itself. The next prompt admitted into the parent
  carries it ahead of its own parts, whether the user sent that prompt or it is another result's
  permitted delivery; every acknowledgment, the delivery's and each rider's, is in the same write,
  and a delivery that already landed writes nothing, its riders included.
  Each held result is claimed for that admission, so `task_output` and the prompt cannot both carry
  it. `delivered` therefore always means a saved prompt or call result holds it, except rows a
  restart interrupts, which are settled at startup as before.
- Stop: session Stop (`POST /sessions/{id}/abort`) reaches its workers and its background commands
  even with no turn running and reports whether anything was stopped. `?only=turn`
  (`Engine::stop_turn`) stops the turn and the foreground workers under it, and leaves the Stop
  count alone: background workers and commands run on and their ends still wake the conversation.
  The composer's Stop sends `only=turn` while the turn runs; once it is idle and background work
  remains, the icon-only button names it in its tooltip ("Stop 2 workers, 1 command"), takes a press only after 500 ms so
  a double press stops just the turn, and sends the plain Stop (`ui/composer-stop.tsx`). `task_stop`
  and `POST /tasks/{id}/abort` cancel one worker's token; a Stop that arrives before the worker
  registers waits for it. Worker permission and question asks carry the worker's session id and
  inherit the owner's approvals.
- Waiting, not thinking (`sessionWaiting` in `engine/store.ts`, on by default, Settings > Appearance
  > Thinking indicator): a conversation that is idle while background commands or background workers
  run (each wakes it when it ends), or busy with only waiting calls running (a `process` wait, or
  `task_output` with `wait_seconds`), shows a flipping accent hourglass in the sidebar in place of the
  pulsing accent dot, and the Thinking row laid out as usual, the hourglass in place of its figure and "Waiting on 1 worker, 2 commands" as its label, shown even with the Thinking label off (shimmer follows its setting). A retrying request never counts. Live waiting calls are tracked by part id from
  events (`waitCalls`, beside `liveTools`), and a transcript loaded mid-wait is read directly.
- Restart: opening the store marks rows still `queued` or `running` `interrupted` (never rerun,
  never delivered as a prompt), before anything in the new process can launch a worker. An
  interrupted foreground result remains owed until its parent call is closed, even
  when the parent message already finished. Older interrupted foreground rows acknowledged while
  their calls stayed pending or running are made owed again, using the session/call-id index.
  Recovery reads that one call rather than the parent's entire transcript. Once the
  engine listens, `recover_tasks` handles owed results by mode. A background one is delivered as
  above, compared against the durable Stop count, so a Stop before the restart still suppresses
  it. A foreground one is never a prompt: if its launching call's result never landed (still
  pending or running, or failed to save), the result is written into that call and marked handed
  over in the same write; otherwise it is settled.
- `task.updated { task }` is published on launch, start, ending and delivery.
- An ended worker's record carries `edits`, the files its transcript changed with `edit`, `write`
  and `apply_patch`: one row per file in first-change order, totalling each call's recorded
  `fileChanges` (or, for calls older than those, the counts of its diff's hunks). They are read from
  the worker's own tool calls through `idx_part_call` the first time the record is shown after it
  ended, then kept in `task.edits`; a resumed worker's later edits belong to the record that resumed
  it. A turn's edited-files card lists every subagent's files without loading one transcript; it
  once loaded each, five requests per worker, and could still miss edits beyond a worker's first
  page. The session list leaves `result` out, which no screen reads from it; `GET /tasks/{id}` and
  `task.updated` still carry it. Measured on a thread with 598 workers: its list is 5ms once kept;
  the one-time fill of records older than this read 129MB of their tool calls in 3s.
- `task_output { task_id, wait_seconds? }` answers for the calling conversation's own background
  tasks only, waiting at most 10 minutes. A foreground task is refused: its result belongs to the call
  that launched it, which holds the claim from the moment it returns until its result is saved, and
  if that save fails the result is recovered into that call, never taken by another. A worker that
  could not start, or was stopped, is still the launching call's own (failed) result, handed over
  in the write that saves it. `task_stop { task_id }` stops one of the conversation's tasks.
  `task_message { task_id, message }` tells a running one something without stopping it: steered into
  its running turn, else kept in its mailbox (`session/tasks/mail.rs`) and added to its next turn's
  prompt; a worker waiting on a `wake` command wakes for it, reads it and waits again. A worker that
  ends with mail unread runs one more turn to read it; once its mailbox closes, a message is refused.
  None of these is offered to subagents.
- UI: the engine store keeps `tasks[parentSessionId]`, loaded with the transcript
  (`GET /sessions/{id}/tasks`) and folded from `task.updated`. A task only moves forward, so a
  snapshot that raced an event never replaces the newer record. The transcript's `task` row takes
  its state from the record (matched by `taskId` metadata or call id): a background receipt is a
  finished call but stays running until its worker ends, and reads failed when the worker failed,
  stopped or was interrupted. Above the composer, a Background tasks dock lists the conversation's
  background workers while any is queued, running or not yet delivered, each with its state, the
  running worker's current tool, Stop (`POST /tasks/{id}/abort`) and a link to its transcript.
  Running workers come first, then queued workers and undelivered results. Delivered history is
  newest first under a separate "Finished tasks" disclosure, closed by default. The two lists
  scroll independently within viewport-relative height limits, so a long history never pushes
  active workers or the composer off screen. Switching conversations closes both disclosures.
  Foreground workers are not listed there; their row in the transcript already waits for them.
  In the transcript a subagent is one line: three dots that orbit while it works (grey once queued
  or done, red on failure), its description, shimmering while it runs, then its agent, progress
  and time in faint text. A background worker has a small layers icon before those details, and
  in the sidebar the same icon replaces its arrow; hovering it says "background". Its row times
  the worker (launch to end, from the record), not the launch call's instant.

Initial async mode is selected at launch. Foreground-to-background promotion and
adding to a running background task (opencode's `waitForPromotion` and
`background.extend`, experimental there) are planned for M5. Agent teams, arbitrary
cross-agent messaging and automatic post-crash execution resume are not required
for the first implementation. `/spawn` stays a user-only,
one-call spawn with an independent session lifetime.

#### Async worker acceptance gates

- Controlled slow background worker returns a receipt and the main does useful
  work before the result arrives; foreground mode still waits. Two workers can
  finish out of order with correct attribution and bounded concurrency.
- Resolver fixtures cover explicit true/false, agent default, omission and disabled
  background mode. Skill-context inheritance and workflow-like prose cannot silently
  change the execution choice.
- Pending permissions/questions block only the right job; denial, individual Stop,
  session Stop and parent naturally idle have distinct outcomes.
- Completion races Stop, parent input and reconnect without reviving canceled work
  or attaching a result twice. Launch receipt is not a second completion tool result.
- Restart around terminal result/notification commit preserves delivery and marks
  unfinished jobs interrupted, with no automatic replay of uncertain effects.
- Completed workers disappear from active UI, remain inspectable in parent history,
  and never become permanent conversation rows. UI reload/parent compaction preserves
  outstanding-job identity. Branch Stop remains independent.

Use fake providers, controlled tool barriers and drain/receipt signals. Ordinary
tests require no paid inference. Existing foreground/branch checks stay checked;
these async criteria are new pending M3 work.

### M4: cutover

- The exit audit (end of `docs/research/opencode-exit-inventory.md`, at `016f239cc`) names, for each
  overlay and parity item, the test that carries it or the decision that dropped it; its gaps are
  M4 lines in `CHECKLIST.md`.
- `drift-migrate`: sessions, messages, parts, todos, credentials to keyring,
  `opencode.json` to `drift.json` with a report of unmapped keys.
- Model-family base prompts (done; see "Each model gets the base prompt written for its family"
  below). The Settings base-prompt override (global or per family, CHECKLIST) edits these same
  recipes.
- Rename env vars and paths. Delete `engine/*`, `@opencode-ai/sdk`, overlays, build scripts.
- Remote gateway collapses into the engine router (done): `/engine/*` is the engine's own router served in the gateway's process, the engine's token added after device sign-in, and the event socket leased to the device's credentials (`api::Lease`); device auth and TLS stay in `src-tauri` (`docs/remote.md`).
- Docs rewritten. Perf numbers against the M0 baseline published in release notes.

#### Importing opencode conversations

`crates/drift-migrate` (`import_sessions`) brings opencode's conversations into `drift.db`. The
shell runs it on a background thread (`src-tauri/src/opencode_import.rs`) at startup and again
after a workspace is added. Each run reads every `opencode*.db` in opencode's data directory,
`opencode.db` first. It never writes them, and reads each inside one read transaction, so a
running opencode does not tear a conversation. Before the conversations it adds workspace rows for
opencode projects that had sessions (`Store::import_opencode_workspaces`) and tells the UI with `workspaces-changed`.

- **Progress.** The shell emits `opencode-import` `{done, total}` for every conversation it
  finishes, and the sidebar shows "Importing from opencode" with a bar until the last is in.
  A conversation an interrupted run left half written (`imported_session.complete = 0`) is not
  counted as already here (`Store::holds_session`): the next run discards it and writes it again.
- **Order.** The most recently used conversations come first, so the sidebar fills from the top
  within seconds; subagents follow once every conversation that could have started them is in,
  and one giant old conversation (47,269 messages here) no longer holds up everything newer.
  A workspace row made from an opencode project without a name takes its folder's name, as adding
  a folder does.
- **Which conversations.** One lands in the workspace whose directory it ran in, else in the one
  holding its opencode project's repository root; directories compare without case, slash style or
  a trailing slash. A subagent goes with its parent and is listed `hidden`. A conversation with no
  workspace is counted in the report by directory and skipped, so adding that workspace imports it
  on the next run. Removed workspaces are not targets.
- **Once only, in pages.** `imported_session` (migrations 33 and 34) records every import.
  `Store::begin_import` writes the session archived (out of the list) with an unfinished record,
  `import_page` writes at most 100 messages or about 2 MB per transaction, and `finish_import`
  lists it and completes the record. A run that stops midway leaves an unfinished record; the next
  one deletes that copy and starts the conversation over, and a failure inside a run discards it at
  once (`discard_import`). A conversation already present or completely recorded is skipped, so one
  the user deletes after import never comes back. A subagent whose parent failed waits for the next
  run with it.
- **Bounded.** opencode is read 200 messages at a time and each message's parts on their own
  (`source::messages_after`, `parts`), never a whole conversation (one here holds 47,269 messages
  and 2.3 GB of parts). A part stored past 8 MB is streamed off disk through SQLite's blob reader:
  a tool call keeps its name, id, state, input (up to 64 KB) and the first 64 KB of its output, the
  rest skipped as it is read; any other part that large is read whole. While an import runs, the
  shared connection's automatic checkpoint is off and a connection of its own checkpoints after
  each page (`ImportCheckpoints`), since a checkpoint inside a commit held the connection for up to
  300 ms each time.
- **Ids.** Session ids stay, so subagent links, task results and Drift's archive records still
  join. Message and part ids are minted in this engine's form from their timestamps, in opencode's
  written order, with a short hash of the opencode id: opencode ids sort above native ones, so
  without this a new turn would sort before the history. The same row always gets the same id.
- **Mapping.** Text, reasoning, tool calls, files, compaction boundaries (pointed at the new id of
  the message they kept) and todos map to native parts. An Anthropic reply's thinking keeps its
  signature (`metadata.anthropic.signature`, `redactedData`), so continuing on the same Claude
  model sends it its own reasoning back; replay already sends a signature only to the model that
  wrote it. A tool call that never finished becomes an error with no output. opencode's per-step
  bookkeeping (`step-start`, `step-finish`, `snapshot`) is dropped: its tokens are already on the
  message and its snapshots name a shadow repository keyed by the old path. Anything else (`patch`,
  `agent`, `subtask`, synthetic nudges, a call missing its id) is kept as an unknown part inside
  `{"type":"opencode","data":"<original JSON>"}`, which no native type matches: opencode's raw
  synthetic `text` would otherwise read back as a native text part.
- **Undo.** Edits in a conversation's newest 30 messages that are also under a week old get native
  undo records (`undo::records`). opencode kept only a diff per file (whole versions only in older
  builds), so each version is rebuilt from today's file by applying the diffs backwards, newest
  edit first across every conversation imported in the run: an edit, a new file `write`, and a
  patch's adds, updates, deletes and moves. A diff must match exactly where it says (line endings
  aside); one that does not, a `write` over an existing file, or a part past 8 MB ends the rebuild
  for that call's files, so neither it nor any older call on them gets a record. Versions go into
  the workspace's undo history (`Snapshots::store_bytes`) and the record carries `owner` and `at`
  as a native one does, so undo, redo and the kept-file check work unchanged. Every other imported
  writing call is named by undo as `unrecorded`. On this machine 46 of the imported calls got
  records; the window is the user's choice, since older edits almost never still match.
- **Size.** Tool metadata no view reads is left behind: a patched file's whole before and after
  (its diff becomes the `patch` its panel draws), a read's `display` and `preview` copies, and any
  diff over 1 MB (one patch to a generated file kept 331 MB). On a 19 GB opencode database with
  1,479 matching conversations the import is 2.8 GB (4.5 GB before trimming).
- **Cost, measured** on that database (release build, Windows): the first run takes about 62 s on
  its background thread at a peak of 91 MB; a store read made every 20 ms meanwhile waited at most
  123 ms, and 3 of 2,905 waited over 50 ms. Every later start finds everything imported in 20 ms.
  Before paging, the same import peaked at 2 GB and held reads up to 4.5 s.
- **Archived.** A conversation archived in opencode or in Drift (`session_meta`) arrives archived
  as of the import, so the seven-day purge gives it a full week to be restored.
- **Settings** (`drift_migrate::import_settings`, run first each time). Each item comes in once,
  recorded in the setting `opencodeImported`, so a sign-in the user removes or a server they delete
  stays gone; the last run's report is `opencodeImportReport`, and the shell logs it. What was
  left out is also grouped by kind (`LeftOut`: sign-ins, plugins, settings, servers, failed copies)
  as names only, so the window words it in the user's language.
  - `auth.json`: an API key goes in for a provider Drift has (a local server's placeholder is
    ignored); an Anthropic, OpenAI or xAI sign-in goes in with its refresh token and expiry, since
    Drift renews those itself. Other sign-ins and unknown providers are reported. A provider already
    signed in to Drift keeps its own. opencode v2 keeps sign-ins in `opencode.db`'s `credential`
    table (`drift_migrate::sign_ins`), one row per credential with `integration_id` naming the
    provider; the one v2 would use is taken (the active row, else the newest), a `key` read as an
    API key and an `oauth` as a sign-in with `metadata.accountID` as its account. v2 copied
    `auth.json` into the table once and renews sign-ins there, so for a provider in both the table
    wins. An `external` credential (Azure CLI's own sign-in) and a row with no provider (an older v2
    connector row) are reported or skipped like any sign-in Drift cannot read. Only the shared
    `opencode.db` is read for sign-ins.
  - MCP servers, from the shell's `mcp_server` table (Drift's old manager) and then opencode's
    config (`OcConfig::servers`): v1's directly under `mcp`, v2's under `mcp.servers`, which wins
    for a name in both (a v1 server named `servers` or `timeout` is told apart by its `type`, as v2
    does; `mcp.timeout` and per-server timeouts are not read, as before). `local` becomes stdio (command split from its
    arguments), `remote` streamable HTTP with its headers and any pre-registered OAuth app (v1's
    `clientId`, v2's `client_id`). `{env:NAME}` and `{file:path}` are read at import; one that
    cannot be read refuses the server rather than save a blank secret. A server is left on only
    when it was on in opencode (not `enabled: false`, not v2's `disabled: true`) and approved in
    Drift's old approval step (its exact fingerprint, `mcp_external::fingerprint`), so nothing the
    user never allowed starts by itself; a v2 server was never approved there, so it arrives off.
    A name Drift already has, or one with characters a server name cannot hold, is reported.
  - opencode's config folder: its global `AGENTS.md`, `agents/` (or `agent/`), `commands/` (or
    `command/`) and `skills/` are copied to `~/.config/drift`, where Drift reads the user's own
    instructions, agents, commands and skills; a file already there is kept. Its `plugins/` are
    named in the report and not copied. Once copied, a file the user deletes stays deleted.
  - opencode's global config, v1 and v2 keys side by side in one file as v2 allows: for a value
    both set v2's wins, as in v2 (`config::convert`). `model` (`provider/model`; v2's `#variant`
    or `{ providerID, model, variant }` form too, the variant reported since drift.json's model has
    none), `default_agent`, `instructions` (made absolute), the permission rules and `providers`
    become `~/.config/drift/drift.json`, written only when it does not exist yet. `opencode.json` is
    read first and `opencode.jsonc` when it is missing or does not parse. Project-level opencode
    files are not read.
    - Permissions (`settings::permissions`): v1's `permission` (a decision, or a decision or pattern
      map per kind) and v2's `permissions` (an ordered list of `{ action, resource, effect }`). Kinds
      map to Drift's: `bash` and v2's `shell` to `bash`, `task` and v2's `subagent` to `task`,
      `edit`, `write` and `patch` to `edit`, and `read`, `glob`, `grep`, `webfetch`, `skill` and `*`
      as they are; any other (`external_directory`, `doom_loop`, `websearch`, ...) is reported.
      opencode lets the last matching rule win and drift.json the first, so v1's rules are read in
      the order written (`OcConfig`, not a sorted JSON object), v2's follow them as v2 appends
      them, and the whole list is reversed: `{ "*": "ask", "git *": "allow" }` still allows
      `git status`, a `"*"` key written before `bash` still loses to it, and a v2 rule beats a v1
      rule it overlaps. A single decision (`"permission": "allow"`) is opencode's
      `{ "*": decision }`; any other value is named in the report.
    - Agents and commands (`settings::definitions`): v1's `agent` and `mode` (each a primary agent)
      and v2's `agents`, and v1's `command` and v2's `commands`, become Markdown files in
      `~/.config/drift/agents/` and `commands/` (`<name>.md`), the shape Drift reads; a file already
      there is kept, and a name that cannot be a file name is reported. An agent keeps its prompt
      (v1 `prompt`, v2 `system`, with `{file:...}` read as opencode reads it), `description`,
      `mode`, `hidden`, `disable` (v2 `disabled`), model and level (v1 `variant`, v2 `#variant`),
      v1's `tools` map (`false` entries) and its rules in written order, since Drift reads an
      agent's rules as opencode does, the last match winning. A command keeps its template,
      `description`, `agent`, model and `subtask` (v2 `subagent`); a model level is reported, since a
      Drift command has none. Anything else (`temperature`, `steps`, `color`, `request`, ...) is
      reported by name. A definition in opencode's config wins over a file of the same name in its
      config folder, which is copied after.
    - Providers (`settings::providers`): v1's `provider` and v2's `providers` (v2's wins for an id
      in both) become drift.json `providers`: `name`, the address (v1 `api` or `options.baseURL`, v2
      `settings.baseURL`) as `baseUrl`, the key variable (`env`'s first, or an `apiKey` written
      `{env:NAME}`) as `apiKeyEnv`, and each model's `name`, `limit.context`, `limit.output` and
      whether it takes images. A key written out is reported (Drift keeps keys with its sign-ins),
      as is every other field (`npm`, `package`, `headers`, costs, variants, ...).
    - `compaction.auto` sets Drift's own switch (`autoCompact`) unless the user already set it in
      Drift. `compaction.keep.tokens` (v1 `preserve_recent_tokens`) is reported: Drift sizes the
      history it keeps to each model. `snapshot` or `snapshots` set to `false` is reported, since
      Drift always keeps its undo history; `true` is what Drift does. The other compaction fields
      (`buffer`, `reserved`, `tail_turns`, `prune`) are reported.
    - Everything else (`tools`, `skills`, `plugin` and v2's `plugins`, `share`, ...) is named in the
      report; plugins are JavaScript and Drift runs none.
- **Queued prompts.** opencode keeps prompts it queued but never ran in `session_input` (v2:
  `session_inbox` rows of type `user`); the import names the conversations holding any
  (`Report.pending`, `source::pending_inputs`) instead of running them, since they were meant for a
  moment that has passed.
- **opencode v2.** v2 keeps the `opencode.db` name and adds its own tables beside v1's. Its
  migrations (`packages/core/src/database/migration/`) never drop `session`, `message`, `part`,
  `todo` or `project`; they drop `session_input` and add `session_v2`, `session_message` (one row
  per message, its whole content in `data` and its order in `seq`), `session_inbox` and
  `credential`. A database that was v2 before v2's split renamed `session` to `session_v2`, so no
  table is required: whichever of `session` and `session_v2` exists is read (`source::sessions`).
  - Which copy. v2 copies each v1 conversation into its own tables under the same id. A conversation
    in both is read from v1, which keeps more (parts, signatures, diffs for undo, todos), unless v2
    has a row newer than its last v1 message: then it went on in v2 and v2's copy, with its title,
    is read. A `session` row whose messages are all in `session_message` (opencode-next.db) is read
    as v2. Each conversation is still imported once, whole or not at all, by the same pages.
  - Rows (`map::v2`), read one at a time since a row holds every call's output: `user` becomes a
    user message with its text and files (base64 becomes a data URL); its mentioned agents and
    skills are kept raw. `assistant` maps text, reasoning (signature from `state`, as v1's
    `metadata`) and calls (name and input as v2 wrote them, so `shell`, `subagent` and `path` stay;
    result text in order, a returned file named, `streaming` or `running` an error with no output);
    an `aborted` error is aborted, another error is an error, a `length` finish ends `length`, a
    `content-filter` finish ends `refused`. A finished `compaction` with a summary becomes a boundary
    keeping nothing and a summary message holding v2's summary and its `recent` text, which is how
    v2 replays it. `idle` and the `agent-switched`, `model-switched` and `location-switched` markers
    are dropped as bookkeeping. Every other row (`synthetic`, `system`, `shell`, `skill`, a running
    or failed compaction, a native one with no summary, a row that does not parse) is a user message
    holding it raw in the same `{"type":"opencode"}` envelope; an unknown item of a reply is kept
    raw in its place. A row past 8 MB keeps each call's input up to 64 KB and output up to 64 KB and
    drops its metadata, as an oversized v1 call does.
  - v2 calls get no undo records (only v1's diffs are rebuilt), and v2 conversations bring no todos,
    since v2 has no todo list.
  - Decisions made for v2 on 2026-10-19 while Kyle was away, each open to change:
    - A conversation in both shapes comes from v1 unless v2 has a row newer than its last v1
      message; v2 bumps no v1 table when a conversation goes on, so this is the one signal.
    - v2's tool names and inputs are kept as written (`shell`, `subagent`, `patch`, `path`) rather
      than renamed to Drift's; they show as calls of tools Drift does not have and replay as written.
    - Bookkeeping rows (`idle`, the three `*-switched`) are dropped; every other row without a
      Drift shape becomes its own user message holding it raw, rather than riding on a neighbour.
    - A v2 compaction becomes a boundary keeping nothing plus a summary carrying v2's `recent` text,
      since v2 keeps its tail as text, not as message ids.
    - v2 calls get no undo records, and a v2 row past 8 MB is cut down as an oversized v1 call is.
    - Sign-ins: the `credential` table beats `auth.json` for a provider in both, and only
      `opencode.db` is read for them, not channel databases.
    - The kind map serves v1 as well: v1's `task`, `glob`, `grep`, `skill`, `write` and `patch`
      rules, reported before, now come in.
    - Agents and commands from either shape are written as Markdown files, since drift.json has no
      agents or commands; v1's `agent`, `mode`, `command` and `provider`, reported before, now come
      in too. A definition from opencode's config wins over its folder's file of the same name.
    - `compaction.auto` sets Drift's `autoCompact`, an equivalent the plan did not list; Drift's own
      setting wins. `snapshots: true` is not reported, since it is what Drift does.
    - A provider's key written out is reported, not saved as a sign-in; provider ids keep their
      spelling (v2's renames of `azure-cognitive-services` and `google-vertex-anthropic` are not
      applied).
    - v2 MCP servers go through the same approval as v1's, so they arrive off unless Drift's old
      approval step allowed that exact definition.
    - A model's level is reported for drift.json's `model` and for commands, which have no level.
- **Summary, once.** A run that brought anything in, or left anything out, keeps a summary in the
  shell (conversations, undoable edits, queued prompts, folders waiting for a workspace with temp
  folders dropped, sign-ins, servers, copied files, `LeftOut`) and emits `opencode-import-done`.
  `opencode_import_summary` hands it out once and clears it, so the window shows it in a dialog
  (`src/ui/import-summary.tsx`) after the run and never again, rather than as a permanent panel.
- **Prompt cache.** The first message sent in an imported conversation misses the provider's cache
  (Drift's system prompt and tools differ from opencode's), a one-time write for that history;
  turns after it cache as usual.

### M5: hook seam

- `Hook` trait finalised with serde types (`hook/mod.rs`), with the WebAssembly runtime as its
  first implementation. See "Plugins" below.
- Background task controls: a foreground task the user moves to the background keeps running under
  its owner's scope and delivers like any background task; `task_output` (or a sibling call) can add
  a follow-up to a background task still running, which it reads at its next step. Both keep the
  worker's ownership, Stop fencing and one-delivery rules.

### Plugins

A plugin is a WebAssembly component implementing the `plugin` world of
`crates/drift-engine/wit/drift.wit`. The engine runs them with wasmtime (`hook/wasm.rs`), behind
the default `wasm-plugins` feature; without it, listed plugins report that the build runs none.

- Contract: `name()`; `before-tool(call) -> allow | deny(reason) | replace(json)`;
  `after-tool(result) -> keep | replace(output) | note(text)`; `prompt-submit(prompt) -> keep |
  replace(text) | add-context(text) | deny(reason)`; `turn-end(reply) -> accept | note(text) | continue(text)`; `permission(ask) -> pass | allow |
  deny(reason)`; `compaction(event) -> proceed | instruct(text)`;
  and `session(session, kind)` for created, running, idle, updated, deleted and compacted. Tool inputs travel
  as JSON strings. Host interfaces, each imported only by plugins that use it and listed as the
  plugin's capabilities: `host` (`log`, `config`), `store` (per-plugin key-values in the
  `plugin:<entry>` setting), `files` (read and write under the event's workspace, checked after
  canonicalising; a write makes no folder through a link leading out of the workspace), `process`
  (`run` with cwd the workspace, output 64 KiB per stream, a minute at most), `http` (`fetch` on
  the engine's client, 30 s, 1 MiB, reading the body only up to that cap) and `notify` (`show`, published as
  `Event::PluginNotice`, which the UI shows as a toast titled with the plugin's name).
- Sandbox: WASI preview 2 with nothing opened; stderr is inherited so a panicking plugin says so.
  A call gets five seconds of its own time: an epoch ticker thread fires every 100 ms and the
  store's deadline callback traps once `State::deadline` has passed; host calls move the deadline
  on by what they took (`clocked`). No call runs past 120 s of wall clock, WASI sleeps and host
  calls included, so a plugin cannot hold its serialised calls forever. A trap or an unusable answer
  is logged and read as the do-nothing answer (a tool call fails). A trap or timeout also restarts
  the plugin from its compiled component (`InstancePre`), keeping what it declared at load, since
  wasmtime refuses every later call into a trapped store; a trap during load restarts it the same
  way before it goes live.
- Dispatch (`Hooks`): plugins run in the order listed; the first denial wins and a replaced input
  or prompt feeds the next; after a tool, replacements chain and notes collect as one bounded line
  each, named for the plugin (`note_line`), appended with `tool::add_note`. `run_call` asks
  before the permission asks and after the tool returns; a replaced input is checked against the
  tool's schema again, and a read that started early while the reply streamed is dropped if its
  input was rewritten. `admit_once` asks `hook_prompt` for the user's own prompts: a denial is
  `TurnError::Refused` (403 `refused`), context lands as `Part::Context` beside the prompt. After
  `run_steps`, `hook_turn_end` offers the reply and admits a `Part::Context` prompt when a plugin
  continues, three times per user prompt at most, and appends a note as a `Part::Context` on the
  reply, which `assistant_blocks` never sends; the model reads a user-side context part as a system
  reminder from the plugin, and the UI renders every context part as a `plugin` part: one row with
  the plugin's name (`PluginRow`). Session events come off the
  hub's own stream (`relay_session_events`), so every site that publishes one is covered; `compact_once` sends `compacted` itself. `permit`
  consults the hooks only when `decide_under` says Ask, so a rule's allow or deny is never a
  plugin's to change; an allow skips the ask, a deny settles the call as Denied with the plugin's
  reason. `compact_once` appends each plugin's `instruct` text to the summariser's instructions.
- Loading: `plugins` in the user's own `~/.config/drift/drift.json`, each a path or
  `{ path, config }`, paths relative to that directory, `.wasm` only, never from a workspace.
  Compiled code is cached under `<data>/plugin-cache` keyed by the file's hash and wasmtime's
  version, so a plugin compiles once. Loaded at startup; `GET /plugins` reports each with its
  capabilities and error if any; `POST /plugins/reload` reads the file again; `PUT /plugins/enabled`
  switches one off or on (setting `disabledPlugins`, keyed by the drift.json entry), and an off
  plugin is listed but never instantiated. One instance per plugin, its calls serialised, replaced
  only after a trap. `POST /plugins/install` (`config::plugins`) fetches a component over https on the
  engine's client, refuses it unless its SHA-256 matches the registry's, writes it under the config
  directory's `plugins/` and rewrites drift.json's `plugins` list (the file is parsed as JSONC and
  written back as JSON); `DELETE /plugins` and `PUT /plugins/config` edit the same list. Registry
  sources the user adds are the `registrySources` setting on `/settings` (`config::sources`): a
  kind (`url`, `github`, `azure_devops`, `folder`), the location, a ref and document path for a
  repository, `allow_http`, and an extra root certificate; a token is a secret in the credential
  store under `registry:<id>` and only `has_token` is reported. `Fetcher` reads a source's document
  and files: a GitHub source through the contents API with the raw media type and the tarball API,
  Azure DevOps through the items API (zip for an archive, told apart from tar.gz by its first bytes),
  a folder straight from disk with no climbing out, a URL with the token only on its own host.
  `GET /registries/fetch?source=` returns the document, and the install endpoints take `registry` so
  a download goes through the same source.
- Settings (`hook::settings`): a plugin built for the `configurable` world (which `masking` and
  `searching` include) exports `settings()`, read once at load: a key, label, description and kind
  each, the kinds `text` (default, placeholder, multiline, secret), `number` (default, min, max,
  integer), `toggle`, `choice` (value and label pairs), `items` (a list of strings) and `pairs` (an
  object of strings, with labels for both columns and which side is secret). `GET /plugins`
  reports them as `settings`; `host.config()` fills every declared key left unset with its default
  (`with_defaults`); `PUT /plugins/config` refuses a value that does not fit its kind with 400
  `plugin` naming the setting (`problem`) and writes nothing. Undeclared keys pass through. The UI
  draws a field per setting with rows and `+ Add` for lists and pairs (`settings-plugin-form.tsx`,
  drafts in `state/plugin-settings.ts`), before the registry's fields and raw JSON. The package stays
  `@0.2.0`, since a new version would break the imports of components already built.
- Tools (`hook::tools`): a plugin built for the `tooling` world exports `tools()`, read once at load
  into `ToolSpec`s, and `call-tool`. `Hooks::tools` wraps each in a `PluginTool`, the first plugin
  keeping a name two declare; `Engine::plugin_tools` drops any a built-in names, and `offer` puts
  the rest between the built-ins and MCP tools (also in `offered_tools` and `GET /tools`).
  `PluginTool::run` loops while the plugin answers `wait`: it shows the status as running
  `metadata.output`, sleeps the retry delay clamped to 100 ms to 60 s, and asks again with
  `waited-ms`, failing once `Context::wait_cap` has passed. The capability list gains `tools`.
- Bundles (`config::bundles`): a Claude Code plugin folder unpacked from an archive pinned to a
  commit under the config directory's `bundles/<id>/` (`config::archive` does the fetching and
  unpacking for skill packs too). `Layout::read` finds its skills, commands, agents, `.mcp.json`
  servers, `bin/` programs and hook events; `Engine::active_bundles` hands the ones that are on to
  `Config::load_with`, which adds their agents and commands under the user's and the workspace's
  and their skills last, with `${CLAUDE_PLUGIN_ROOT}` and `${CLAUDE_PLUGIN_DATA}` filled in, and sets
  `Config::programs`, the `bin/` folders the shell tool puts after its own PATH. A bundle's servers
  are `mcp_config` rows with `bundle` set (migration 40); `save_bundle_servers` writes them,
  `apply_bundle_servers` sets their switches from the bundle's state (the `bundles` setting: the
  whole switch and the parts turned off). Routes: `GET`/`POST`/`DELETE /bundles`,
  `PUT /bundles/enabled`, `PUT /bundles/parts`. Hooks are listed, never run.
- Example: `plugins/guard` (Rust, `wit-bindgen`, target `wasm32-wasip2`): refuses history
  rewrites, notes failed commands, runs the configured test command on `@guard test` and continues
  the turn with the failures; `hook::wasm::tests` builds it into `target/plugins` and runs it.

### After 2.0.2

Decided with Kyle after the 2.0.2 research pass (`docs/research/claude-gaps-2.0.2.md`,
`claude-agent-quality-2.0.2.md`, `claude-desktop-2.19675.md`, `drift-versatility-2.0.2.md`,
`claude-capability-gating-2.26454.md`). Drift stays host-native: commands run on the user's
machine, with no mandatory VM or container, and it works the same with any provider.

**2.1.1, agent correctness.**

- `write` refuses to replace a file that changed since the agent's last full read of it. A full
  read records a hash of what it returned; `write` compares it under the per-file lock it already
  holds. A partial read is not a full view. Drift's own writes and formatter runs record the new
  hash, so the agent never conflicts with itself. `edit` needs nothing: a unique match on stale
  text already misses.
- Skill front matter is honoured: `disable-model-invocation: true` keeps a skill out of the
  model's list, `user-invocable: false` keeps it out of the slash menu.
- Every check result reaches the model as one line: passed, failed, unavailable, denied, timed
  out or stale. A failure links its full log, kept like spooled shell output. A later edit to a
  file a check covered marks its earlier pass stale.
- A turn that ends while a configured check (`drift.json` or Settings, never a command the model
  ran itself) still fails gets exactly one nudge to fix it or say it is blocked. Stop still ends
  the turn at once, and a check that already failed before the turn does not count.

**2.1.2, what compaction keeps.** After the summary, the request carries what Drift already knows
exactly: background tasks still running or owed, the todo list, and the skills invoked, at their
current version. The user's own corrections are not pinned yet; that needs a rule for when a new
goal retires them.

**M6, capabilities.**

- One settings mechanism decides what a session is offered: tools, instruction sections and
  settings. New capabilities are off by default, and with them off a session is exactly what it
  is today. Background processes are the one exception, on by default. `/watch-pr` needs no
  switch, since it starts only when the user runs it.
- Background processes, first (built; `crate::background`, `tool::process`, `session::processes`):
  - `bash` takes `background: true` and returns a process id after at most 250 ms (a second for
    PowerShell, which takes up to 700 ms just to start), so a command that fails at once says so in
    its own result. A command still running at its time limit moves
    to the background with its output so far, instead of being killed: the call returns that
    output and the process id, and is not a failed call.
  - The engine owns each process: a watcher task reads its output into a 256 KB tail in memory
    and a log under `tool-output/<session>/<id>.log` (64 MB at most), and publishes
    `process.updated` when it starts, at most once a second when its last line changes, and when
    it ends. A process ends when its shell has exited and nothing still holds its output open, so
    a server a wrapper script started counts as running. Output is decoded across reads, so a
    character split between two reads is never broken; one cut short at the very end becomes U+FFFD.
  - A `process` tool lists, reads output (only what is new since the model last read, its newest
    20 KB, or the lines matching a regex), types input, interrupts, stops, and waits up to ten
    minutes until a new line matches or the process exits. Background processes get an input
    pipe; a command moved there at its limit keeps its closed one. Typing input asks like `bash`
    does. Interrupt is SIGINT to the process group on unix; Windows has no console to send Ctrl+C
    through, so there it stops the process and says so. A conversation sees only its own processes.
    An id that is not one of them is answered with the list of those that are, as models mistype
    the long ids (116 such calls in 30 days, most of them a `wait` right after the start).
  - A process outlives the turn and Stop. The dock's Stop, archiving or deleting its conversation
    and quitting Drift end it (unix process groups are ended at exit; on Windows the job ends with
    Drift). A subagent's processes end with its run, except one it started to wait on (below).
  - When a process exits, its conversation is told as a `process_exit` prompt with the exit code,
    the end of its output and the log path, starting a turn or steering into the running one, as
    background subagent results do. Nothing is said when the model already saw it end in a call (a call reading or waiting on a process holds a watch, and the notice waits until no call holds one, so the two never race),
    when it was stopped, or when the user pressed Stop since it started; it then shows only in the
    dock. A conversation busy with another job is offered it every 30 s, ten times.
  - Processes show in the Background tasks dock beside background subagents while any runs, with a
    live last line, how long each has run (ticking each second, fixed once it ends), an Open link for
    a printed URL, and Stop. A row opens to its command and output in the shell call's own view
    (`ShellOutput`), read from `GET /processes/{id}/output` (the newest 64 KB kept in memory, which
    marks nothing read for the model) when opened and every second while it runs. Ended ones join
    the finished history.
  - The cards above the composer (Settings > Appearance > Above the composer) tuck in behind it as one
    stack by default, or stand apart, each rounded on its own with a gap. The todo list, Background
    tasks and rolled back messages can each be hidden; permission requests and questions cannot,
    since a turn waits on them. Hidden background work still shows in Stop and the waiting
    indicator.
    The prompt a process's end adds folds like an answered question (`NoteBox`): how it ended and
    its description, opening to its command, the end of its output and the full log. The
    orchestrator's status and its nudges fold the same way.
  - Settings > Execution > Shell has three switches, on by default and kept by the engine
    (`backgroundProcesses`, `shellHandoff`, `subagentWake` in `/settings`). Subagents wait on their
    commands off (or background processes off): bash's schema has no `wake` and a `wake: true` call
    is refused before the command starts, so a subagent waits in the foreground or its background
    commands end with its run. Background processes off: turns are not
    offered `process`, bash's schema has no `background`, its description says to pass a larger
    `timeout` and never start servers, and a `background: true` call is refused. Hand-off off, or
    background processes off: a command at its time limit is stopped and the call fails, as before.
    The time limit is the shell timeout; while hand-off is on its row reads "Move to the background
    after", and a model's `timeout` may only shorten it: a command never stays in front past the
    setting (2.4.2; a merge verify passed `timeout` 60 minutes and held the turn 28 minutes past a
    5-minute setting). With hand-off off a larger `timeout` still keeps a long build from being stopped.
  - A URL a process prints is handed back to the model. With the chrome-devtools MCP that is the
    whole browser check: start the dev server, wait for its URL, look at the page, stop it. Only a
    local server's address counts (localhost, 127.0.0.1, 0.0.0.0 or [::1] with port 80 or 1024 and
    up), and only while the process runs; addresses tests merely print are ignored.
  - Shell commands get `PYTHONUNBUFFERED=1` unless the environment sets it, so a Python script's
    output arrives as it is printed rather than when it exits.
  - Usage review, 2026-10-11 (325 background processes, 214 background subagents over 15 hours):
    70% of background commands finished within two minutes and two thirds were started alone and
    then waited on, so bash's description now says to run commands in the foreground, since the
    hand-off covers long ones, and to use `background: true` only for servers, watchers and work
    done meanwhile. A subagent's start note says it is not told when the process ends and that the
    process stops with its run, so it waits before reporting. `task_output` waits up to ten minutes
    (it was 120 s; 133 calls had timed out at it) and takes `task_ids` to return when the first of
    several finishes.
  - Processes live in memory: a restart of Drift ends them (the job holding them closes). Each
    running one is noted in `drift.db` (`background_process`, migration 54) and removed when it
    ends, is stopped or its conversation is archived, but not when Drift quits. One still noted at
    the next start was ended by the restart: after resumed turns start, its conversation gets one
    `process_exit` prompt (`restarted`, "Ended when Drift restarted") per conversation with each
    command, the end of its log read from disk and the log path, and the model is told anything it
    held (a lock, a half-written file) may need cleaning up before it runs again. A conversation
    the user pressed Stop in since, a subagent's or an archived one is not told. (Ona's coordinator
    lost an hour to a merge check killed this way: its lock stayed held and nothing said so.)
    Undo cannot capture what a background process changes after its call returned.
- Worktrees: a toggle when a thread starts, never mid-turn. Drift makes branch `drift/<name>` from
  the current commit in a folder under its data directory and says that uncommitted changes were
  not copied. Spawned threads inherit the toggle and branch from the parent's worktree. Drift never
  merges back; the header names the branch. Purging the thread removes the worktree if its branch
  is merged and asks otherwise.
- `/watch-pr` on one PR: Drift polls it through `gh` about once a minute, wakes the thread when CI
  fails or a review comment arrives, and stops at merge, close or the fifth wake. Pushing still asks.

**Not doing.** Side replies while busy (steering and async questions cover them) and moving
Explore to a cheaper model (its model can already be pinned in Settings). Trimming old tool
results while the cache is warm stays out (it breaks the prompt cache); a request that misses it
anyway clears them (see "Prompt cache"). Deferred tool schemas came in 2.4 for Claude and OpenAI, once
Kyle's workspaces still sent 131 KB of MCP schemas across 185 tools.

### After the opencode v2 review

Decided with Kyle on 2026-10-19 after comparing the native engine with opencode v2.0.32
(`docs/research/opencode-v2-comparison.md`, which names the v2 source for each item and how to
clone it). Read v2 for its edge cases and tests, then build Drift's version in Drift's own terms;
nothing is ported line for line. Work in the order below. Each item ends when its tests pass and its
row in `CHECKLIST.md` is ticked. The "Design first" items get a written proposal for Kyle and no code.

**Quick fixes.**

- **`~` in tool paths.** `Context::resolve` expands a leading `~`, `~/` or `~\` to the user's home
  before folding, for every tool that takes a path (`read`, `write`, `edit`, `glob` and `grep` paths,
  `apply_patch` headers, `bash` `workdir`, `save_image`). Permission checks see the expanded path, so
  an outside path asks as before. Tests: `write ~/x` asks for the home path and never creates
  `<workspace>/~`; a file literally named `~x` inside the workspace still resolves there.
- **Stream idle limit.** The default idle limit between stream chunks rises from 300 s to 900 s on
  every route (`llm/http.rs` `Timeouts`); `drift.json` `timeouts` still overrides it and Stop still
  cancels at once while waiting. The header limit is unchanged.
- **Tool input repair.** Before `tool::schema::problems` runs, the call's input is repaired where its
  schema allows exactly one reading: a stringified object or array parsed, `"20"` to a number or
  integer, `"true"`/`"false"` to a boolean, `null` or `{}` for an optional field removed, extra keys
  on a closed object dropped, nested fields and local `$ref`s followed to depth six. Anything
  ambiguous (unions with more than one candidate, `anyOf` plus `oneOf`) is left for validation to
  report. MCP tools get the same treatment from their own schemas. The repaired input is what runs,
  what plugins see and what history stores. Tests: the cases in v2's
  `test/plugin/tool-input-repair.test.ts`, each as a Drift test, and one ambiguous union left alone.
- **Gemini malformed finishes and the wire sweep.** `MALFORMED_FUNCTION_CALL` and
  `MALFORMED_RESPONSE` become retryable within a turn's normal retry budget, keeping no partial
  output. Then go through the "Wire fixes to sweep" list in the report, and the rest of
  `git log 7f964bbb00..501b15af2 -- packages/ai`, for the wires Drift has (Anthropic, Responses over
  HTTP and WebSocket, Chat Completions, Gemini, Bedrock, Vertex, Ollama). Each fix either gets a
  Drift test that failed before the change or a line in the report saying Drift is not affected and
  why.
- **Cache affinity.** The cache key a request carries (`prompt_cache_key`, the Codex `session-id`
  header) is the root of the session's tree: a task worker uses its parent's root, a fork or spawned
  thread its source's root. The Responses WebSocket connection, and its `previous_response_id`
  continuation, stay keyed by the session itself; check `llm/openai/websocket` before changing the
  key, because two sessions must never share a continuation. Tests: a fork's first request carries
  the parent's key; a worker and its parent hold separate sockets with the same key.
- **Edit matching against v2's cases.** Drift's `edit` stays exact first. Port the cases in v2's
  `test/tool-edit.test.ts` as Drift tests and adopt what fails: the same quote, dash and space
  folding `apply_patch` already does (one character for one, so offsets map back to the original
  bytes), then trailing whitespace per line, and per-region line endings in a mixed CRLF and LF
  file. A tier is used only when the exact match finds nothing, and more than one match is still a
  miss. Record which cases Drift already passed in the report, and bring the `edit` row of "Trade-offs
  kept on purpose" in line with what lands.
- **`todowrite` answers in one line.** The tool is kept (the report's usage numbers show models use
  it to plan long turns). Its result stops echoing the whole list as pretty JSON, which is 54% of
  the tool's tokens and stays in every later request; it answers "Todo list updated: 3 of 5 done,
  now: <current item>". Its description asks for an item to be marked done as it finishes, not in a
  batch at the end. The list itself stays in the call's metadata for the UI.

**Cache stability.** These four are one piece of work; land diagnostics first so the others can be
measured.

- **Cache-prefix diagnostics.** For each request, hash the tool definitions, each system block and
  each message as sent (after masking). Keep the last request's hashes per session in memory. When a
  reply reports a cache read far below the previous request's shared prefix, log one line at info
  with the session, the first segment that changed and the expected and actual cache reads. No UI.
  Test with the scripted provider: changing AGENTS.md mid-session logs the instruction segment.
- **Instruction baseline.** A session's system prompt is frozen when its first request is built,
  and changes arrive as updates in the conversation instead of a rebuilt prompt.
  - Sources, each with a key: the base prompt (family prompt or the user's override) with the shared
    rules, a subagent's own prompt, the skills list, the subagents list, each MCP server's
    instructions, each instruction file (AGENTS.md or CLAUDE.md chain, `instructions` entries), the
    environment (working directory, git, platform, scratch directory), the model name and the date.
  - The baseline renders them most shared first: base and shared rules, agent prompt, skills,
    subagents, MCP instructions, instruction files, environment, model, date last.
  - Before each request, every source is read once and hashed. A changed, added or removed source
    becomes one engine-made `instruction_update` part, saved in the transcript ahead of the input it
    precedes, so every later request replays the same bytes. It lists what changed in a
    `<system-reminder>`: the new text, or for a removed source that it no longer applies. A source
    that fails to read keeps its last value. Values are stored once, content-addressed, through the
    existing blob store; a session keeps its baseline and current hashes in a new table.
  - Two failures v2 shipped and fixed later. An update must sit where every wire accepts it: the
    Responses API refuses developer or system context straight after a tool output (opencode issue
    #55389), so on that wire an update rides in the next user message, and a mid-conversation
    system message (below) is used only where it is accepted. A source follows configuration, not
    connection state: an enabled MCP server that is reconnecting keeps its last instructions, so
    reconnects, tab switches and app restarts announce nothing (#55529 counted 419 needless
    re-announcements in 22 days).
  - Switching the model to another prompt family, a finished compaction and a committed undo start a
    new baseline from current values. A fork or spawned thread copies its source's baseline and the
    update parts in its copied range, so its prefix matches its source's byte for byte. A worker gets
    its own baseline when created.
  - The UI shows an update part folded, like other engine notes: "Instructions changed" and the
    source names. The context meter counts it as system prompt.
  - Tests: a date change, an AGENTS.md edit, an MCP server connecting and a skill switched off each
    produce one update and an unchanged system prompt; the same request built twice is identical; a
    fork's first request shares its source's prefix; compaction and undo re-baseline.
- **Reasoning level changes keep the cache.** On models that accept a per-message effort, a level
  change keeps the request's top-level effort as it was and adds a system message carrying
  `output_config.effort` at the change, saved like an instruction update; v2 does this for Claude
  Opus 5+, every Claude 5.1+, and GPT-6 Sol and Luna on Responses. Which models qualify is a catalog
  capability, never a model id check at request time. Confirm the wire shape in Anthropic's and
  OpenAI's current docs before building it. Tests: switching a Claude 5.1 session from high to low
  sends an unchanged prefix plus the marker; a model without the capability changes the top-level
  value as today; an undo past a marker drops it.
- **Newer Claude request features.** Confirm each in Anthropic's current docs first (context7
  `/websites/platform_claude_en_api` lists mid-conversation system messages and
  `compact_20260112`), then adopt what checks out, each behind a catalog capability:
  - Mid-conversation `role: "system"` messages for engine reminders and instruction updates (Opus
    4.8+ and Claude 5+ in v2). One must follow a user turn or tool results and never split a
    `tool_use` from its `tool_result`; v2's `lowerMessages` in `protocols/anthropic-messages.ts`
    shows where they move otherwise. Models without it keep `<system-reminder>` text.
  - Thinking `block_binding` with `prefix_mismatch_behavior: "drop_block"` and its beta header as the
    default on the models v2 enables it for.
  - `between_tools` thinking: find out what it does, then decide whether it is a reasoning variant.
- **Warming and cache lifetime.** Settings > Execution gains a Prompt cache group, all off by
  default and kept by the engine:
  - Warming: after a conversation's last real request, send a keep-alive request every interval
    (default 4 minutes) until the window (default 30 minutes) has passed. It is the session's next
    request as it would be built, plus a transient prompt (default: do no work, use no tools, reply
    OK), with calls forbidden as one-shots already do (`Request::no_tool_calls`), on the same account.
    Nothing is saved to the transcript; its usage is charged to the session's cost. Any real request
    restarts both timers. Never for workers, archived sessions or while a turn runs; a failure is
    logged and the next interval tries again.
  - Interval, window and prompt are editable under the switch.
  - A one-hour cache option for Anthropic routes that accept `ttl: "1h"`, with the doubled write
    price shown beside it. Shipped as a per-provider option for API key, Bedrock, Vertex and
    OpenRouter; the subscription always has it.
  - Tests: a keep-alive goes out after the interval and stops at the window; a real prompt resets
    both; none for a worker.

**Turn robustness.**

- **Continue past the output limit.** A reply that stops at the output limit with no complete tool
  call no longer ends the turn: an engine-made note ("Your last reply hit the output limit. Do not
  apologise, recap or repeat yourself. Break the remaining work into smaller pieces.") is saved and
  the turn takes another step. A third length stop in a row ends the turn with the current error. A
  tool call cut off by the limit is still not run; its error now includes the first 2,048 characters
  of its input and tells the model to split the payload. A turn already in its wrap-up step
  (`tool_choice: none`) ends as today. Tests: one length stop then a normal reply finishes the turn;
  three in a row stop it; a cut-off `write` gets the excerpt.
- **Resume after a restart.** A Settings > Execution switch, on by default: "Resume interrupted
  turns after Drift restarts". On startup, each top-level conversation whose turn was running when
  Drift stopped (and not stopped by the user) has its unfinished calls settled as interrupted, as
  now, then gets an engine-made note that Drift restarted mid-turn and that interrupted calls may or
  may not have taken effect and must be checked before repeating, and its turn starts again on its
  saved agent, model and level. At most two automatic resumes per user prompt. Workers keep today's
  recovery. With the switch off nothing resumes. Tests: a turn killed mid-stream resumes once with
  the note; a turn the user stopped does not; a third crash in the same prompt does not resume.

**Importer.** `drift-migrate` understands opencode v2. v2 keeps the `opencode.db` name and adds its
own tables beside v1's; confirm from `packages/core/src/database/migration/` which v1 tables
survive. Conversations made in v2 (`session_v2`, `session_message`) are imported like v1 ones, each
whole or not at all, with unmapped parts kept raw; v2 sign-ins in the database's `credential` table
are imported like `auth.json`. Config: `permissions` (ordered, last match wins, actions `shell`,
`subagent` and `edit` mapped back to Drift's kinds), `agents`, `commands`, `mcp.servers` with
`disabled`, `providers` with `settings.baseURL`, `snapshots`, `compaction.keep.tokens`, with v1
and v2 keys allowed side by side in one file as v2 allows. Anything without a Drift equivalent goes
in the import report. Tests: fixture databases and configs in both shapes. Built as "opencode v2"
and the Settings bullets under "Importing opencode conversations" describe, with the decisions
listed there.

**Features.**

- **Web search.** A `websearch` tool (`query`, optional `limit`) returning url, title and snippet
  per result, permission kind `websearch` with the query as its resource, run unasked by default
  like `webfetch`. Every provider, built-in or plugin, implements one engine trait (`search`,
  plus how it reports a rate limit), so routing never knows which kind it called.
  - Built-in providers: Firecrawl (`POST /v2/search`; confirm the shape in Firecrawl's docs), Exa
    and Tavily. Each takes a list of keys, from Settings > Web search into the credential store, or
    the usual environment variables. A key answering 401 or 402 (Tavily's 432 and 433 too) is set
    aside for an hour and the next is tried; a 403 counts only when its text is about the key or its
    account, since Firecrawl also answers 403 for a site it will not read, and once that walked a
    page through every key and set them all aside for the rest of the run. A 429 cools that key for
    its `Retry-After`. This covers the key rotation Kyle's balancer does, inside the engine, with no
    local proxy.
  - Credits: Settings > Web search > Credits asks each built-in key's account at once
    (`POST /websearch/check`), through endpoints that spend nothing: Firecrawl's
    `team/credit-usage`, Tavily's `usage` (plan and pay-as-you-go left, capped by the key's own
    limit) and Exa's `websets/v0/teams/me`, which proves the key works but tells a plain key no
    balance (Exa reports one only to a team service key). Each answer feeds routing: a refused or
    spent key is set aside, and one with credit left is tried again at once. Firecrawl's overdrawn
    balances read as 0. Keys on one Firecrawl team each report the team's balance, so the summed
    total can count one balance more than once.
  - Plugin providers: a `searching` world in `wit/drift.wit` that includes `plugin` and exports
    `search-providers` (id, name) and `search` (query in, results or an error out, the error able to
    say "rate limited, retry after N seconds"). The engine calls the plugin directly; a plugin that
    needs the network uses the existing `http` host interface. Plugins built for `plugin` alone keep
    loading, as with `masking`.
  - Routing: `websearch.provider` in drift.json and Settings is a provider id, `auto` (the first
    available in the user's order, moving to the next when every key of one is cooling or it fails)
    or off, which removes the tool. A session keeps the provider that last answered it. Cooldowns
    are shared by every session in the workspace.
  - Provider-native search (Anthropic's `web_search` server tool, the Responses `web_search` tool)
    is a later step; do not build it here.
  - The firecrawl-balancer plugin (in `Drift-Plugins-Private`, outside this repository) keeps
    serving the firecrawl MCP server's scrape and crawl calls; web search no longer needs it. Leave
    it alone.
  - Tests: a 402 moves to the next key; a provider with every key cooling hands over to the next
    provider and comes back after the cooldown; a plugin provider answers through the example
    plugin build; off removes the tool.
  - Built (2.4.0). `websearch/` routes and holds the three wire shapes (`providers.rs`); the tool
    is `tool/websearch.rs`, offered only while `web_search_available()` (not off, and some key or
    plugin provider exists). Keys are a JSON list per provider in the credential store under
    `websearch:<id>`, then the environment variable's; Settings lists only their last four
    characters, and its eye button fetches one key in full (`GET /websearch/keys`, 2.6.1), since
    Drift may be the only place the user keeps it. Refusals (401 to 403, Tavily's 432 and 433) set a key aside until a key is added; a
    429 cools it for its `Retry-After`, 60 s when it names none. Only those move to the provider's
    next key: a timeout, a 5xx or a page it could not read would fail the same way on every key, so
    that request skips the provider's other keys and goes to the next provider (2.4.2; eleven
    Firecrawl keys each timing out held one webfetch for 330 s). Cooldowns are engine-wide rather
    than per workspace, since a key is the user's whatever the workspace. When only paused keys
    stand in the way, a request waits for the first to come back, up to 60 s, and tries once more;
    a failure says how long until a paused key is free. Each provider is sent at most four requests
    at once and the rest queue, so a burst of searches is not a burst of 429s. "Always" on a search
    grants `websearch *`, as v2 saves it, because an exact query never repeats. API:
    `GET/PUT /websearch`, `GET/POST/DELETE /websearch/keys`. The example plugin is `plugins/searxng`.
  - Decision taken while Kyle slept: no `websearch.provider` in drift.json. The keys live in the
    credential store and Settings manages both, so a second source would only add a precedence
    rule; it can come later if a team wants it set in a file.
  - Pages through providers (2.4.0, after trying Firecrawl's MCP). The same keys and routing read
    pages and list sites, so Drift needs no Firecrawl MCP for what a coding agent uses of it:
    - Each provider says what it can do (`Provider::can`), and routing asks only those, in the same
      order with the same rotation. Firecrawl searches, reads a page (`/v2/scrape`, main content as
      markdown), lists a site (`/v2/map`, ordered by `search`) and searches its developer index
      (`categories: [{type: developer}]`: GitHub issues, pull requests, READMEs and docs). Exa reads
      pages (`/contents`). Tavily reads pages (`/extract`) and lists a site (`/map`, which orders
      nothing, so its URLs are ranked here by how many of the query's words they hold). Plugin
      providers only search.
    - `websearch` takes `content` (each result's page too, up to 12,000 characters each; Firecrawl's
      `scrapeOptions`, Exa's `contents.text`, Tavily's `include_raw_content`), `source: developer`,
      and `site`: that site's pages instead of a web search, with `content` a crawl kept to ten
      pages read side by side. A crawl endpoint is not used: it can return hundreds of pages, while
      a site's list and the pages the model picks keep it in control of what it reads.
    - `webfetch` fetches the page itself first, and reads it through a provider when that is
      refused, rate limited or unreachable, or when an HTML page shows under 200 characters of text
      (a page built with JavaScript, a bot check). A 404 or 410, a page too large, or a Stop is
      final. The URL never goes to a provider when its host is local or private (loopback, private
      and shared ranges, link-local, `.local`, `.internal`, a name without a dot) or it carries
      credentials; Off in Settings stops the fallback too. The result says which provider read it.
    - A fetch row shows its site's icon. `GET /favicons/{host}` (`tool/webfetch/favicon.rs`) fetches
      `/favicon.ico`, else the icon the home page links (a plain icon before an Apple touch icon),
      through the public-only resolver, following redirects only to public hosts; icons are capped at
      100 KB and known by their bytes (PNG, JPEG, GIF, WebP, ICO, SVG). Hits are kept in memory, so
      each host is asked once; a miss is asked again after ten minutes, as a site may have refused
      one request. A private or dotless host is never asked. The UI never fetches it itself; an
      icon too close in tone to the theme's background (contrast under 2) gets a backing in the
      opposite tone, unless it fills its square.
    - Tavily's plan and pay-as-you-go limits answer 432 and 433, which set the key aside as a 402
      does. Snippets lose markdown link syntax and heading marks, which Firecrawl's descriptions
      now carry, and the search engine's "More results from" tail.
    - A page's text leaves out site chrome: Firecrawl gets `excludeTags` (nav, aside, footer, and
      navigation, banner and dialog roles; `onlyMainContent` alone kept docs.rs's whole header menu,
      a fifth of the page) and Exa `excludeSections`; Tavily has no such option. Then the run of
      link-only lines before the text goes, whichever provider read it. A site widget written as
      sentences (an accessibility notice, mdBook's keyboard help) stays: no rule tells it from text.
- **MCP elicitation.** Drift advertises the spec's elicitation capability and answers
  `elicitation/create` (and the 2026-07-28 era's `input_required` requests) through the question
  card: each schema property becomes a question, an enum becomes options, a boolean yes or no,
  strings and numbers free text checked against the schema. Accept, decline and cancel map to the
  card's answer, dismissal and Stop. The MCP call waits for the answer, so this card blocks, unlike
  the async questions the model asks, and it names the server. A worker's elicitation is attributed
  to the worker like its other asks. Tests against a stand-in server for form, decline, cancel and
  a bad answer refused before it is sent.
  - Built (2.4.0): `mcp/elicit.rs` and `mcp/elicit/form.rs`; user-facing behaviour in
    `docs/mcp.md`. rmcp drives both eras' requests through `ClientHandler::create_elicitation`,
    so one handler answers both. Each connection's client keeps the calls in flight on it, and a
    question goes to the newest. The protocol has no field naming which call a 2025-era request
    belongs to, and two of Drift's calls on one connection at once are rare; when those calls come
    from different sessions the question is declined, so it never reaches another conversation. A rejected answer
    asks the card again with the problem shown, rather than sending it and letting the server
    refuse. The tests use the stateless HTTP stand-in; the 2025 stdio path goes through the same
    handler and is not tested separately.
- **References.** `references` in drift.json maps a name to a path (relative to the file, absolute,
  or `~/`), `{ path, description }`, or `{ repository, branch }`. A git reference is cloned shallow
  under Drift's data directory and fetched at most once a day when used. The instruction baseline
  lists each reference's name, description and local path. Reads and searches inside a reference
  run without asking (secrets still ask); writes ask as for any outside path. A project's drift.json
  may declare references, but a project reference outside the workspace takes effect only once the
  user approves it, like a project's check commands. The composer's `@` picker offers references.
  Tests: a reference read runs unasked; a write into it asks; an unapproved project reference
  grants nothing.
  - Built (2.4.0): `config/references.rs`, `session/references.rs`; user-facing in
    `docs/engine.md` "References". Decisions taken while Kyle slept: approving a project reference
    is answering the ordinary outside-path read ask (Always leaves the usual folder grant), not a
    separate card; a project's repository reference is listed but never fetched, since a committed
    file must not make Drift fetch from the network; a project reference never replaces the
    user's of the same name; clones are made and fetched in the background, so the first turn
    lists a repository as still being cloned. Not done: the `@` picker offering references (the
    mention reader would also need to treat a reference as free to read).
- **Worktrees.** Build the M6 worktree item, and give the model `worktree_create` (name),
  `worktree_list` and `worktree_remove` (name, `force` to drop uncommitted changes, which asks), plus
  `session_move` (directory), which takes effect when the current step ends, never mid-call. A
  drift.json `worktree.setup` list of commands runs in a new worktree, each asking like `bash` unless
  allowed; it is how a project copies `.env` or installs dependencies. Drift never merges. Tests:
  create, move, list and remove through a real turn on a temporary repository.
  - Built (2.4.0): `worktree.rs` (git, paths, removal and purge), the tools in `tool/worktree.rs`,
    the session row's `worktree` (migration 44), and the composer's branch button with the header's
    branch name; behaviour and decisions are in `docs/architecture.md` "Worktrees". Decisions taken
    while Kyle slept: worktrees live under `<data>/worktrees/<workspace id>/<name>`; the tools are
    offered only inside a git repository; permissions use the kind `worktree`, with only
    `remove --force <name>` asking by default; setup commands are `bash` asks on the create call,
    nearest file wins; a branch is deleted only by `git branch -d`; workers share their parent's
    worktree and a spawned thread branches a new one from it; the purge removes a worktree only when
    it is merged, clean and unused, and keeps it otherwise. The M6 row stays open: asking at purge
    time, a switch for a thread already started, and removal from the UI are not built.
- **Plan files.** The plan agent may write and edit Markdown under
  `<data>/plans/<workspace id>/` and nowhere else; an edit elsewhere fails with a message naming
  that folder. Its reminder says to discuss the plan in the conversation and write a file only when
  the user asks. Other agents read plan files without asking, and compaction carries the paths of
  the session's plan files beside 2.1.2's carried state. Tests: plan writes there, is refused
  elsewhere, and build reads it after a switch.
  - Built (2.4.0): `session/plans.rs`, the refusal in `session/turn/calls.rs`
    (`read_only_refusal`), the read and write defaults in `tool/context.rs`; user-facing in
    `docs/engine.md` "Plan files". Decisions taken while Kyle slept: the exception covers any
    read-only primary agent, not only the one named plan (subagents such as explore stay fully
    read-only); a write needs the tool to name every path it touches, so `bash` never writes a
    plan; the plans folder is named in the environment block rather than a per-turn reminder, so
    the cached prefix stays stable; 2.1.2's carried state is not built yet, so after a summary the
    workspace's plan files are listed on their own, by name and at most ten, which also keeps that
    note stable; it lists the workspace's plans rather than tracking which session wrote each.
- **Queue as an option.** A prompt is delivered as `steer` (the default, today's behaviour) or
  `queue`. The composer queues with Alt+Enter, by clicking Send with Alt held (it shows the queue icon), or
  by a long press on Send on a touch screen. A queued
  prompt is saved durably, outside the transcript, and shown above the composer with edit, discard
  and "send now", which steers it. When the turn ends, steers waiting are delivered first, then one
  queued prompt starts the next turn; the next one waits for that turn to end. After Stop, queued
  prompts stay and start only when the user sends one. The prompt queue removed in the app test pass (`git log --grep='remove the prompt queue'`)
  queued agent and level changes, which is a different job; reuse its admission fencing, not its
  rules. Tests: two queued prompts run as two turns in order; a steer sent meanwhile lands first;
  Stop starts none.
  - Built (2.4.0): `session/queue.rs`, `store/queued.rs` (migration 44), `api/queue.rs`, and in
    the UI `src/ui/composer-queue.tsx`; user-facing in `docs/engine.md` "Queued prompts".
    Decisions taken while Kyle slept: the composer has no send menu to put a choice in, so a queue
    button appears beside Send while a turn runs; a queued prompt starts through admission with a
    new `new_turn_only` flag, so it is refused as busy rather than steered when a delivery turn got
    there first, and tries again when that turn ends; its submission id is `queue:<id>`, so a crash
    between admission and taking it off the queue replays rather than doubles it. Not verified: the
    queue row in a browser (covered by typecheck and a unit test only).
- **ACP.** `drift-engined --acp` serves the Agent Client Protocol on stdio, so an editor such as
  Zed can drive a Drift session: new session, prompt, streamed updates, cancel, permission requests,
  and the tool call view. Read the current spec at agentclientprotocol.com first and v2's
  `packages/cli/src/acp` for what editors exercise. The engine stays the authority; ACP is a
  translation over the in-process API. Tests drive it over a pipe with recorded JSON-RPC.
  - Built (2.4.0), in `crates/drift-engined/src/acp/`, documented in [acp.md](acp.md). JSON-RPC is
    hand-written over `serde_json` rather than the `agent-client-protocol` crate (six methods, a
    fast-moving crate twenty times the size). The engine only gained `drift_engine::start`, the
    background work `listen` ran, for hosts without HTTP. `--model provider/model` picks new
    sessions' model, since ACP v1 has no stable model choice. A `cwd` is added as a workspace when
    Drift lacks one; `session/load` replays history and refuses another directory. Asks from the
    session and its subagents go to the editor; "always" is offered only when it would widen the
    grant, and a cancelled answer rejects. The editor's MCP servers, fs and terminal are not used;
    model questions are declined; no modes, config options, list or fork. A prompt is registered
    as its request is read, so an immediate cancel is never lost; a hang-up stops its turns.
    Tests: initialize and new session, a streamed read call and reply, an allowed edit with its
    diff, a rejected edit, a subagent's ask, cancel, hang-up, and load.

**Voice and media.** Settings > Voice grows from dictation into speech in both directions; each
cloud option is off until the user picks it and adds a key, and `docs/voice.md` says plainly
which choices send audio or text off the machine.

- **Cloud transcription for dictation.** Beside the local whisper models, the user can pick a
  transcription provider: OpenAI, Groq, Deepgram, ElevenLabs Scribe or AssemblyAI (confirm each
  one's current endpoint and model names in its docs). Streaming providers fill the composer as
  the user speaks; the rest transcribe each segment the existing segmenter cuts. A failed request
  says why and leaves the recorded audio for a retry; it never falls back to another provider by
  itself. Keys live in the credential store and the request is made by the shell or engine, never
  the webview. Tests with a recorded response per provider.
  - Built (2.4.0). The engine makes the request (`voice/transcribe.rs`, `POST /voice/transcribe`),
    with keys under `voice:<provider>` (`PUT/DELETE /voice/keys`), so the phone and browser get it
    through the engine connection; local whisper stays a shell command. Every provider transcribes
    per phrase; streaming is left for voice mode. A failed phrase is kept with Retry and Discard,
    and later phrases wait behind it. Tests replay each provider's recorded answer from a stand-in
    server. Decisions taken while Kyle slept, with reasons in `docs/voice.md`: one fixed model per
    provider, voice keys never borrowed from Models sign-ins or the environment, ElevenLabs gets no
    vocabulary (surcharged), choices kept per device.
- **Read aloud.** A play button on every finished reply, and an optional "read replies aloud" switch.
  Providers: OpenAI and ElevenLabs speech, plus a local voice that needs no account (pick one that
  builds like whisper does and say why in `docs/voice.md`). What is spoken is the reply's prose:
  code blocks, tables and file references are named, not read. Playback stops on a new prompt,
  Stop or switching conversations.
  - Built (2.4.0). `POST /voice/speak` (`voice/speech.rs`) speaks one piece with OpenAI
    `gpt-4o-mini-tts` or ElevenLabs `eleven_flash_v2_5` as MP3; `src/voice/speakable.ts` turns
    Markdown into prose and cuts it into 2,500-character pieces; `src/voice/read-aloud.ts` plays
    them and stops on a new prompt, Stop, a conversation switch or the button. The local voice is
    the webview's `speechSynthesis` limited to `localService` voices: no model, no build step, no
    dependency, where Piper, Kokoro or sherpa-onnx would add ONNX Runtime and a model download.
    Read aloud and auto-read are both off by default.
- **Image generation.** A `generate_image` tool, offered only when Settings turns it on and a
  provider is chosen: OpenAI, Google and xAI image models to start. Input: prompt, size, optional
  reference images from the workspace, and an output path inside the workspace or scratch. The
  saved file is returned to the model as an image so it can check the result, shows in the
  transcript, and its cost is charged to the session. Permission kind `generate_image`, asking by
  default because every call is billed.
  - Built (2.4.0). `imagegen/` holds the settings, who pays and charging; `imagegen/providers/`
    one module per wire with its prices; `imagegen/size.rs` reads `size` (`auto`, a ratio such as
    `16:9`, or `WIDTHxHEIGHT`) into each provider's terms. The tool is `tool/generate_image.rs`,
    offered only while `image_generation_available()` (a provider chosen and an API key for it).
    Settings > Execution > Image generation picks Off (the default), OpenAI, Google or xAI, the
    model and a default size; it is the engine setting `imageGeneration`. API:
    `GET/PUT /image-generation`, and `GET /blobs/{hash}` so the transcript can show the image a
    call returned (base64 and its sniffed type).
  - Wires, checked against each provider's docs on 2026-10-19. OpenAI: `POST /v1/images/generations`,
    or `/v1/images/edits` in its JSON form with `images: [{image_url: data URL}]` when references
    are given (no multipart, so reqwest needs no new feature); `output_format: png`; a ratio maps
    to the nearest of 1024x1024, 1536x1024 and 1024x1536, pixels pass as given. Google: Gemini
    `models/{model}:generateContent` with the references as `inlineData` parts before the prompt,
    `responseModalities: ["TEXT", "IMAGE"]` and `imageConfig {aspectRatio, imageSize}`, the
    nearest listed ratio and the tier (`512`, `1K`, `2K`, `4K`) that holds the longest side asked
    for; text beside the image is returned to the model as the provider's note. xAI:
    `/v1/images/generations` or `/v1/images/edits` (one `image`, or `images` for several, as data
    URLs), `response_format: b64_json`, `aspect_ratio` from its list and `resolution` from pixels.
    Defaults: `gpt-image-2`, `gemini-3.1-flash-image`, `grok-imagine-image-2.0`. At most five
    references per call, xAI's limit, each scaled as tool images are; PNG, JPEG and WebP only.
  - Keys: first a key saved for images in Settings > Image generation (`imagegen:<id>` in the
    credential store), then the provider's API key from Settings > Providers or its environment
    variable. The image-only key exists because the credential store keeps a sign-in or an API
    key per provider, never both. A Grok or other subscription sign-in pays for nothing here; a
    ChatGPT sign-in pays for OpenAI images (below).
  - Paths: references and the output must resolve inside the workspace or the scratch directory;
    anything else is refused before a request is sent, and such a call asks nothing (it cannot
    cost anything). Without `path` the image goes to `<scratch>/images/<call id>.png`, named for
    the call so its asks, its undo record and its run agree. The output's extension picks the
    format (.png, .jpg, .jpeg, .webp) and the image is re-encoded when the provider sent another.
    An existing output passes `write`'s guard (read this session, unchanged since) before the
    provider is paid and again before saving; a reference counts as read, as `read` showing it
    would, so a model may replace the image it worked from.
    Asks: a read ask per reference, an edit ask for the output (workspace and scratch allowed as
    usual, guarded files asked), then the `generate_image` ask with the prompt as its pattern and
    the provider named in its title. "Always" grants `generate_image *`, as for `websearch`.
    Auto-accept answers it like any other ask; that is the user's own switch.
  - Result: the saved file goes back as the call's image (`metadata.images`), so the turn stores
    it as a blob and the model sees it; `metadata.files`, `provider` and `cost` are set. The
    transcript shows it under the call's row (`src/ui/tool-image.tsx`), fetched by hash, opening
    in the lightbox. A `read` of an image keeps its picture the same way; its row shows the path
    and the picture when expanded, so the file never has to be found and opened by hand.
  - Cost: added to the reply that made the call with one `UPDATE ... cost = cost + ?`
    (`Store::add_cost`), so parallel calls never undo each other, and published as
    `message.updated`; it is charged as soon as the provider answers, before the file is written,
    since the image is billed either way. xAI reports `usage.cost_in_usd_ticks` (1e10 to the
    dollar), used as is. OpenAI and Google report tokens, priced per million from a table in
    `providers/` (OpenAI: text in, image in, image out, text out; Google: input, text and
    thinking out, image out), the longest model-name prefix winning so a dated snapshot is priced
    as its model. A model with no table entry and no reported cost is charged nothing and the
    result says so; xAI falls back to its lowest per-image price only when an answer names no
    cost. A call stopped mid-request is not charged, though the provider may still bill it.
  - Decisions taken while Kyle slept: Gemini `generateContent` over Imagen `predict` (current docs
    centre on Gemini image models, and it takes references); the model picker lists only the known
    models, though the API accepts any name; one size setting rather than a quality setting, since
    quality is not shared by the three; xAI's lowest-tier per-image price as its fallback, an
    underestimate for higher resolutions; the image is not offered to read-only agents (it writes a
    file).
  - ChatGPT plan and more providers (2.4.0, after Kyle asked). A ChatGPT sign-in pays for OpenAI
    images from the plan's allowance: `POST {codex}/images/generations` and `/images/edits` on
    the Codex backend, the dedicated routes Codex itself has used since openai/codex#23989, signed
    as the model list is (`llm::openai::signed_by_subscription`), with the Images API body minus
    `output_format`. Not the hosted `image_generation` tool on `/responses`: that path rejects
    `tool_choice`, depends on a chat model choosing to call it, and runs `gpt-image-2-codex` whatever
    is asked. Reported by others probing it: the backend may ignore `size`, and an image's cost is
    not returned, so the plan's images cost the conversation nothing. Settings picks which pays
    first when both can (`openaiFirst`, plan by default); the second takes over only when the
    first answers 401 to 403 or 429 (refused or spent), never on a bad prompt or a server error,
    which the second would repeat or may already have billed. The result says when it handed over.
  - Added providers: Recraft (OpenAI-shaped generations, `imageToImage` on V3 for one reference,
    `credits` units a thousand to the dollar; vector models left out, an SVG is not saved),
    Black Forest Labs FLUX.2 (submit, poll `polling_url`, fetch the signed result; `cost` in
    credits a cent each; up to the tool's five references as `input_image..`), Stability AI
    (multipart to `core`, `ultra` or `sd3` with its model; published credits per model; Core takes
    no reference), Ideogram 3.0 (multipart `generate` or `remix`; the model picked is its
    rendering speed; no price is reported or published per call, so none is charged), fal.ai (any
    endpoint path typed as the model, sync mode; references as `image_url`/`image_urls`; no price),
    and three servers the user runs, which bill nothing: ComfyUI (a built-in checkpoint workflow,
    the first listed checkpoint by default, a reference uploaded and encoded as the start), Stable
    Diffusion WebUI (`/sdapi/v1/txt2img` or `img2img`, the checkpoint as an override; needs
    `--api`), and any OpenAI-compatible server (address, model and an optional key; with a key its
    images count as billed at an unknown price). Ollama's image generation was dropped upstream
    (v0.32.6), so it is not offered. Each provider states the references it takes and a call over
    it is refused before anything is sent. The ask names who pays: "OpenAI on your ChatGPT plan",
    "Recraft (billed)", "ComfyUI at <address>". `PUT /image-generation/keys` saves a key.
  - Not verified against the real services: every wire is tested against a stand-in server only.
    ComfyUI's built-in workflow suits SD 1.5 and SDXL checkpoints; models needing their own loaders
    (FLUX, SD3 in split files) need a workflow Drift does not build.

**Design first.** A short proposal in `docs/research/` for Kyle covering the questions below; no
code until he picks.

- **Voice mode.** A spoken conversation with the agent: either a realtime speech model (OpenAI
  Realtime, Gemini Live) that hands coding work to a normal Drift turn and speaks the outcome, or a
  pipeline of transcription, a normal turn and read-aloud. Cover latency, interruption, what
  happens during long tool runs, cost per minute, permission asks by voice, and the Android app.
  v2 has a realtime voice session endpoint and voice delegations from its iOS app to read
  (`packages/core/src/voice.ts`).
- **Code Mode.** The report's "Code Mode in practice" has what is known. First measure: the
  tool-definition bytes and tool count per request across real workspaces (Kyle's chrome-devtools,
  firecrawl and context7 set included), and how many turns chain three or more MCP calls whose
  middle results the model only passes along. Then compare four paths: nothing; Anthropic's own
  tool search with deferred tool definitions where the wire offers it; deferred MCP schemas behind
  a Drift search tool on every wire; an `execute` tool running a JavaScript subset in an embedded
  engine (name the crate and its size) with typed signatures in the instruction baseline. Cover
  permissions inside a program, a hard time limit, Stop, how the UI shows nested calls, MCP servers
  that already wrap their tools in their own code mode, and what each costs on a cache-warm
  conversation, where tool schemas are already cheap.
- **Compaction by the provider.** The report's "Compaction by the provider" has what is known.
  Answer: whether `/responses/compact` or in-request `context_management` works on ChatGPT
  sign-ins as well as API keys; whether an encrypted compaction item survives Drift's move to
  another account of the same provider; how undo, fork and the context meter treat a window that
  cannot be measured locally; whether Anthropic's readable compaction block can stand in for
  Drift's summary on Claude, including on a model switch; and a measured comparison on two long
  real sessions (cost, and whether the next turns lose track of the work) against Drift's own
  summary.
- **Models choosing a worker's model.** How a `model` argument on `task` would sit with Settings >
  Agents pins, an agent file's model, a command's model and the accounts that can serve it; whether
  the model may only pass a model the user named in this conversation (v2's rule) or may pick a
  cheaper one itself, and under what budget; whether a `models` listing tool is needed; what the
  sidebar shows. Today's rule, that the model can never send a worker to a provider of its
  choosing, stays until Kyle decides.

### Trade-offs kept on purpose

- Undo restores only what Drift's own file tools wrote; changes made by shell commands (`sed -i`,
  `rm`, codegen) are named, not reverted. In return undo never overwrites an edit the user made at
  the same time.
- `edit` is exact first, then only typography folding and trailing whitespace (Kyle chose both
  tiers on 2026-10-19 once each was explained); opencode v1 tried nine fuzzy fallbacks, v2 these
  two. Anything looser misses, and the closest-region message is the remedy.
- Delegation depth is a setting, 1 by default; opencode's `subagent_depth` is the same idea.

## Working on it

- `bun run gates` runs every gate: it builds `drift-engined`, then checks the generated client,
  clippy and `cargo test --workspace` beside typecheck and `bun run test` (files in parallel),
  stops at the first failure and prints only that. A link that fails because Windows antivirus
  held the fresh binary is retried once. About 40 s after an engine edit on a warm build.
- While iterating, `cargo test -p drift-engine --lib -- <filter>` (about 5 s to rebuild); dev
  builds keep line tables only, which cuts that rebuild by about a third.
- `bun run gen:engine` regenerates `src/engine/native/types.ts` from the engine's OpenAPI
  (`drift-engined --openapi`); `bun scripts/gen-engine-client.ts --check` fails when it is stale.
- `bun run dev` starts `drift-engined` and Vite; the browser reaches the engine through `VITE_NATIVE_ENGINE_URL` and
  `VITE_NATIVE_ENGINE_TOKEN`.
- `bun run dev:shell` (with `bun run dev` already running) launches the desktop build as
  "Drift Dev" under the identifier `dev.drift.app.dev` (`src-tauri/dev.conf.json`). The
  identifier gives it its own single-instance mutex and its own data directory, so it runs
  beside an installed Drift and never touches that install's database.
- `bun run bench:engine [opencode|native] [runs]` measures the baselines below against a
  stub provider that answers instantly, so only engine time is counted.
- Every request carries `Authorization: Bearer <token>`; the socket takes `?token=` because
  browsers cannot set headers on a WebSocket. The shell hands the UI the token through the
  `native_engine_status` command.
- The production file fallback and `drift-engined --file-credentials` keep authenticated encrypted
  secrets in `credentials.enc`. Windows defaults to user-scoped DPAPI. Headless hosts without a
  keychain must provide `DRIFT_CREDENTIALS_KEY`, a base64-encoded 32-byte key, for AES-256-GCM; the
  key is not saved beside the file. Missing keys disable persistence rather than falling back to
  plaintext. The file uses mode 0600 on Unix; on Windows it gets a protected DACL granting the
  current user and SYSTEM access. Only the file is restricted: the data directory around it keeps
  the access it inherits, so administrators and backup tools still reach `drift.db`. Saves use private temporary files, flush and
  atomic replacement. An existing plaintext fallback is merged into the encrypted store (which wins
  where both hold a provider), read back, and removed only after that succeeds; one that cannot be
  parsed is kept. Corrupt or wrongly keyed stores cannot be overwritten silently.
  Plain `credentials.json` storage exists only in Rust's test build. Conformance binaries use
  encrypted storage with a fixture key retained across restarts, avoiding the real keychain.
  `DRIFT_ANTHROPIC_BASE_URL` points the Anthropic adapter at a fake for recorded runs.
- Claude subscription sign-in is the PKCE flow Claude Code uses (`llm/anthropic/oauth.rs`).
  Requests made with a subscription token must look like Claude Code's:
  `llm/anthropic/claude_code.rs` adds the identity and billing system blocks, prefixes tool
  names with `mcp_` and the adapter strips the prefix from what comes back. A subscription
  turn's `cost` is what the same usage would cost at the API's rates, as compaction's already
  was, so the cost shown is what the subscription saves rather than zero.
- Google AI Pro and Ultra sign in on the `google` provider through Antigravity's OAuth client
  (`llm/antigravity.rs`), since Google switched off the Gemini CLI's consumer sign-in on 2026-06-18.
  Using it from another client is against Google's terms and can get the account suspended; the
  user chose that risk. The sign-in is the one Antigravity's language server sends (read from its
  binary): its scopes including `aicode`, keys in Go's sorted `AuthCodeURL` order, PKCE in the
  browser and a callback on `localhost:{port}/auth/callback` at a port the system picks (a fixed
  one, as 51121 was, can fall inside a range Hyper-V or WSL reserves), then
  `loadCodeAssist` (and `onboardUser` for its default tier when it has no project) on
  `daily-cloudcode-pa`. The Cloud Code project is the credential's `account` and survives refreshes.
  - Models: the sign-in's `fetchAvailableModels` list, as Antigravity's picker shows it
    (`agentModelSorts`, named by `groupedModels`), Gemini only: Claude and GPT-OSS there take
    another request shape, and tier routers, orchestrators and image models are not chat models.
    Each backend id's level suffix (`gemini-4-neon-xhigh`) is a variant of one model,
    `google/antigravity-gemini-4-neon`, which runs at `high` unless picked otherwise; the request
    puts the level back on the id. The list is kept in `antigravity-models-2.json`, fetched at
    sign-in and hourly (at once when the kept one predates backend details); with only sign-ins
    on Google, the catalog shows only these. Each backend id's `model` enum, numeric
    `thinkingLevel` and `maxOutputTokens` are kept for the requests that name it.
  - Accounts: a sign-in serves only `antigravity-*` models and a Google key only the rest.
  - Usage: `retrieveUserQuotaSummary` groups models that share a 5-hour and a weekly limit; the
    Gemini group's two are the account's session and weekly windows. (Each model's `quotaInfo` in
    the model list carries only the 5-hour one.)
  - Wire (`antigravity/wire.rs`, `antigravity/proto.rs`), matched to Antigravity 2.38's own
    requests as captured through a logging proxy (its language server takes `HTTPS_PROXY` and an
    `AGY_CA_CERT` file, so no system certificate is needed):
    - Every request goes out on `antigravity/go_http.rs`, not reqwest, which always adds `Accept: */*`
      and orders headers its own way. It writes HTTP/1.1 as Go's net/http does: `Host`, `User-Agent`,
      `Content-Length`, the other headers sorted by name, then `Accept-Encoding: gzip`, names in Go's
      case and nothing else (as captured from Antigravity 2.40). TLS offers only `http/1.1` and checks
      certificates with the system's store; connections are kept per host and reused once a body
      ends; `HTTPS_PROXY` is honoured with CONNECT, as Go's transport does. Google gzips every answer
      but the event stream, and gzipped bodies are decoded as they arrive. `User-Agent: antigravity/hub/{release} (aidev_client; os_type={GOOS};
      arch={GOARCH}; cl={build})`. The release and build go as a pair: an installed Antigravity's
      (`antigravity/install.rs`: the release from `resources/app.asar`'s `package.json`, the build
      from the language server's `changelist {build} with baseline`, read once per run off the async
      workers) when its build is newer than the pinned 2.40.0 and 1042482837, else the pinned pair.
      The same release goes in `onboardUser`'s metadata. Token and profile requests say
      `Go-http-client/1.1`, forms sorted by key; profile is `oauth2/v2/userinfo`. Small Cloud Code
      bodies keep Antigravity's field order and `, ` spacing (`{"project":"...", "metadata":{...}}`).
    - The body is written as Go's protojson writes it: fields in declared order, map keys sorted,
      int64 schema bounds as strings, `, ` between items.
    - An agent step (a request with tools): `{project, requestId: "agent/{root}/{ms}/{trajectory}/{s+1}",
      request, model, userAgent: "antigravity", requestType: "agent"}`, where s is the newest step's
      index: every prompt, every reply and every tool call a reply made is one step (checked against
      a captured Antigravity 2.40 conversation with parallel calls and a second prompt). The request carries `sessionId` (a signed 64-bit number from the conversation tree),
      `labels` (cascade from the session, root cascade from the tree, trajectory, `last_step_index`
      s, `request_id` trajectory-n for the n replies so far, `model_enum`, `last_execution_id` from
      the second prompt on, one id for the run the previous prompt started, and the constant source
      and `used_*` flags), and `generationConfig` with only the model's
      `maxOutputTokens` and `thinkingConfig` (the listed level: 1 to 3 as `LOW`, `MEDIUM`, `HIGH`,
      any other, such as xhigh's 100, as its number). No sampling parameters. The system
      instruction opens with Antigravity's `<identity>` block; user turns are enclosed in
      `<USER_REQUEST>` tags, followed by `<ADDITIONAL_METADATA>` with the local time the prompt was
      sent (`convert::Target::timed_prompts`: only prompts with typed text, and from the message's
      own time, so a prompt reads the same in every request and the cache holds; a platform that
      cannot read the local offset from a threaded program writes UTC); tool results go back with
      role `model`.
    - A request without tools, such as a title, goes as Antigravity's `checkpoint` requests do:
      `requestId: "checkpoint/{uuid}"`, its own system prompt, no labels or output limit, and
      thinking at `LOW` with thoughts included unless a level was asked for. (Antigravity 2.40 sends
      every checkpoint to `gemini-3.5-flash-lite`; Drift keeps the model it picked.)
    - Before each model list (at sign-in and hourly) Drift asks what Antigravity asks first:
      `loadCodeAssist`, `fetchUserInfo` and `listExperiments` (`updateChannel: stable`). A quota
      request for the consumer project carries `X-Aicode-Account-Track: consumer`.
    - Tool schemas in Cloud Code's dialect (only the fields Google's `Schema` has, upper-case types,
      every schema typed, `null` as `nullable`, `allOf` folded in, exclusive bounds as bounds).
      Events arrive wrapped in `response`.
    - Not copied: Antigravity's other calls around a turn (`writeTrajectoryAcls`,
      `fetchAdminControls`, `cascadeNuxes`, `tokeninfo`, the AICode `fetchConfig` and the like), the
      `<USER_SETTINGS_CHANGE>` note a prompt carries when the model was picked or changed, its
      title request on every new conversation, and its agent prompt and tools, which Drift's own
      replace.
  - A 403 `TOS_VIOLATION` says the account is suspended, with the appeal link; other 403s are final.
    A 429 naming its `retryDelay` is spent quota, waited out or left for another account; a bare
    429 is not retried, as Google treats retry loops as abuse.
  - Antigravity 2.38 reads settings and conversations from `aicode.googleapis.com`, but its model
    requests still go to `daily-cloudcode-pa`'s `streamGenerateContent`, as Drift's do.
- An API-key Anthropic request with a thinking budget and tools sends `anthropic-beta:
  interleaved-thinking-2025-05-14`, so the model thinks again between tool calls, not only before
  the first; the subscription route already sends it, and adaptive thinking interleaves without it.
  Bedrock sends it in the body (`anthropic_beta`), Vertex as the same header; both checked against
  local stand-ins, not live accounts.
- Anthropic prompt caching uses all four breakpoints: the last tool, the system prompt, and the
  last cacheable block of the two newest user messages. The newest writes the whole prefix; the
  one before it sits exactly where the previous step wrote, so a tool loop pays only for each
  step's new blocks even past the 20-block lookback. Thinking blocks and empty text never carry
  one. The marks are set in the adapter's shared body, so key, subscription (whose extra system
  blocks add none) and Anthropic-dialect gateway base URLs all cache alike.
- A Codex (ChatGPT sign-in) request also carries what Codex's own client sends:
  - `user-agent: opencode/<version> (<os>; <arch>) Drift/<version>`, Codex's
    `originator/version (os; arch) client` form, so the agent agrees with `originator: opencode`.
  - `session-id`, the session, so the backend keeps a conversation's requests together.
  - `x-openai-internal-codex-residency: us` only when the access token claims
    `chatgpt_compute_residency: us`. Codex has no other residency value and never names another
    region.
  - `x-codex-routing-hint: model=<model>`, with `;tier=<service_tier>` when the mode sets one.
  - `x-codex-turn-state`, the sticky routing pin. The backend names one on its answer to a turn's
    first request (the SSE response headers, or the WebSocket's 101). The turn's later requests send
    it back so they land on the same backend. A turn is the prompt that started it (`Request.turn`,
    which a steer changes). The first pin of a turn stays for the whole turn, a new turn starts
    without one, and `openai::turn_state` remembers one pin per conversation.
  - `reasoning.context: all_turns` beside the effort. It is the backend's default today (a probe
    showed earlier turns' reasoning counted with or without it); pinning it keeps that if the
    default changes.
- Codex features Drift does not adopt on the ChatGPT route:
  - Responses Lite (`X-OpenAI-Internal-Codex-Responses-Lite`) requires `parallel_tool_calls: false`,
    which would serialize every tool batch.
  - Mid-response `response.interrupt` is refused (`interrupt_not_supported`) outside Lite, so Stop
    still closes the stream.
  - Server-side compaction (`compaction_trigger`) returns encrypted compaction only that model can
    read, and a Drift session switches models.
  - A PDF goes over SSE (see the WebSocket transport below) rather than being rendered to images or text as Codex does; the
    backend reads PDFs itself over SSE, and a converter would cost a dependency and fidelity.
- OpenAI Responses (API keys and the Codex backend alike) go over a WebSocket (`openai::websocket`).
  Each conversation keeps one connection, keyed by its session, endpoint and every request header,
  so credentials, accounts and modes never share one; a request without a session gets its own.
  The connection's task runs the conversation's requests in order and keeps the last completed
  response. A request whose settings match it and whose input starts with everything it saw and
  said sends only the new items with `previous_response_id`; a tool result is then one item, not
  the whole history. Changed settings, edited or compacted history, a new socket, or the server
  answering `previous_response_not_found` (it replays the whole input once, on the same socket)
  start a new chain. Ultrafast, Fast and Daybreak ride in the body, so they survive the short
  request.
  - The upgrade goes through an HTTP/1.1-only client (the Codex backend answers an HTTP/2 attempt
    with 405) with the SSE request's URL and headers, plus `openai-beta:
    responses_websockets=2026-02-06` for a ChatGPT sign-in. A 101 must carry the right
    `sec-websocket-accept`. An endpoint answering 404, 405, 426, 501 or a 2xx does not take
    WebSockets: that request and the next ten minutes of that endpoint's requests use SSE. Any
    other refusal (credentials, limits) is the request's own error and is not retried over SSE.
  - A connection closes after five idle minutes and is replaced after 55 (the server ends one at
    60). While a turn runs its tools, the idle task answers the server's pings. At most 32
    conversations hold a connection; the least recently used idle one makes room.
  - A response that fails after it began is never re-sent over SSE: the failure goes to the turn,
    whose retry policy decides. A socket that fails to open, or closes or resets before the response
    sends its first event, has sent nothing back, so the same request goes over SSE at once and the
    user sees no failure (2.4.2: one long conversation saw every new socket close within half a
    second, which showed as a failed attempt and a retry every two minutes). A silent server is not
    that case and stays a timeout. A close reports its code and reason. Stopping a turn drops its
    stream, which closes that socket, so a half-read response never serves the next request.
  - A request that carries a PDF goes over SSE. The Codex backend reads a PDF only in the first
    request on a socket; in any later one, continuation or full input alike, it answers
    `unsupported_parameter` ("This input file format requires preparation that is not supported").
    Over SSE the same history, reasoning items included, reads it (verified live 2026-10-29; a
    webfetch of a PDF mid-turn failed every time before this).
  - A conversation whose socket failed (it dropped or would not open) sends its next
    requests over SSE for two minutes (`websocket::dropped`), then tries a socket again. A failure
    within ten minutes of a rest ending doubles the next rest, up to an hour, so a conversation whose
    sockets keep failing settles on SSE. So the
    turn's retry does not wait on a socket opened straight after the one that dropped, which was
    seen to stay silent until the user stopped the turn. An API error is the request's own and
    changes nothing, nor does a silence timeout (a silent server is no fault of the socket) or the
    server's `websocket_connection_limit_reached` (that socket is simply replaced); other
    conversations keep their sockets.
  - Verified live on 2026-10-10 against the Codex backend: two requests completed over one socket,
    the second sent as a continuation, with no SSE fallback.
- A ChatGPT sign-in sees the catalog as the Codex backend takes it (`Engine::catalog_view`,
  `openai::codex::shape`), in the picker, planning, steering and retries alike: GPT models after
  5.4 plus the ones Codex names (`gpt-5.4`, `gpt-5.4-mini`, `gpt-5.3-codex-spark`, ...), never a
  `-pro` model or bare `gpt-5.6`, all at no per-token cost, and the 5.5 and 5.6 lines with a 400k
  window and a 272k prompt cap, so compaction runs before the backend's own limit. Signing in or
  out publishes `catalog.updated` so the picker reloads. Titles run on the cheapest plain model the
  account's own Codex list names (`Offers::small_model`), since the backend refuses anything it does
  not list (it dropped `gpt-5.4-mini` in October 2026); with no list fetched yet, on the
  conversation's own model.
- A ChatGPT sign-in's catalog follows its account's Codex model list (`codex::offers`), fetched with
  Drift's `client_version` (the backend refuses the list without one). Startup and sign-in fetch it
  in the background; a single-flight cache lasts 15 minutes, retries a failed fetch after a minute,
  and never crosses users or ChatGPT accounts. Sign-out discards it. Until a list is cached, nothing
  changes. API keys have no such list.
  - Speed modes: a mode whose `service_tier` the list does not offer for its model is removed. The
    list names `priority` ("Fast") for the GPT-6 models of the account checked on 2026-10-10 and no
    Ultrafast; sending `service_tier: ultrafast` there is accepted but served at standard speed
    (about 80 tok/s, the same as no tier, against about 105 for `priority`). Ultrafast from
    models.dev describes the API, so it only appears for a sign-in whose list offers it. Models the
    list does not name keep every mode.
  - Daybreak: each offered Blue or Red program adds `<id>-daybreak`, named `<Name> Daybreak`,
    keeping the base entry's limits, prices, reasoning, tools and any speed-mode settings. Requests
    send the base model id with `access_programs.cyber` set to the offered program. Unknown programs
    and models without Daybreak are left alone; the regular entries are unchanged, and OpenAI still
    owns authorization. Live comparison on 2026-10-09 found the installed Codex 0.155.0-alpha.9.2
    client sending the same `daybreak_blue` selection and receiving the same `standard` response
    echo as Drift's direct HTTP and WebSocket probes, with no extra Daybreak proof header. Request
    selection is verified; the backend echo does not establish that reduced-refusal treatment was
    applied.
- A provider can hold several sign-ins, used in the order Settings lists them (`credentials::accounts`).
  Each account's secret has its own keychain entry: the first keeps the provider's own key, so a
  credential saved before accounts needs no migration, and the rest are `<provider>~<hex>`. The
  order, names and identities live in one `__accounts` entry beside the provider index. Signing in
  as someone already listed (the ChatGPT account and user in the token, Anthropic's account uuid
  from the token response) replaces that account in place; anyone else joins ahead of the API keys.
  API keys join the end beside sign-ins, as their fallback (`Credentials::add_key`; a key already
  listed keeps its place); a provider with no sign-in keeps one key, which a new one replaces.
  Refreshing a token is single-flight per account and compare-and-sets that account only
  (`Plan::account`).
  - Choosing an account adds no request latency: it is a lookup in `Engine::limits`, an in-memory
    ledger fed by what responses already carry. Codex sends `x-codex-primary-*` and
    `x-codex-secondary-*` headers on every response (window minutes, used percent, reset time;
    10080 minutes is the weekly window, 300 the five-hour one, 0 absent) and a `codex.rate_limits`
    event before each WebSocket response, with `limit_reached` and credits; both verified live on
    2026-10-10. Anthropic's `anthropic-ratelimit-unified-{5h,7d}-{utilization,reset}` and `-status`
    are read as Claude Code reads them (utilization a fraction); their names are not yet verified
    against a live subscription. The adapters pass them on as `Chunk::Limits`, which the turn
    records against its account and publishes as `provider.limits`.
  - An account is spent until its window resets once a window reports 100%, the socket says
    `limit_reached`, or the provider refuses it for usage: a 429 whose kind is `usage_limit_reached`
    or whose limit headers show a full window or a `rejected` status (`Error::limit_reached`, with
    the wait until the reset, from the headers or Codex's `resets_in_seconds`). A full window with
    credits left counts too, so purchased credits are spent only when every account is out.
  - Admission, one-shots and each step take the first account in order that can serve the model
    (`follow_account`, `Engine::account_serves`): it has usage left, was not refused that model, and,
    for a ChatGPT sign-in, its own Codex list offers the model's Daybreak program and speed tier. With
    no account able to, admission sends the first and a running turn stays where it is, so the refusal
    says why. A
    refusal for spent usage marks the account, drops the empty reply and sends the step again from
    the next account at once, without a retry or backoff (`Step::Switch`); an ordinary rate limit
    still waits. Once the first account's window resets, the next step returns to it. Each move
    publishes `provider.switched` with its reason (`limit`, `reset`, `model`, `refusal`), shown as a notice.
  - A chat can be set to one of the provider's accounts (`Session::account`, `PATCH /sessions/{id}`
    with `account`, null for the order; `/account <name|number>` or `/account auto` in the chat,
    offered when the model's provider has more than one account; in a new chat that has sent nothing
    yet, the pick is kept in the UI and set just before its first prompt, if that prompt's model is on
    the same provider). While that account suits the turn, every request goes to
    it (`Engine::pinned_account`, read from the store each step so a change applies from the next
    request): a new turn starts there, a step moves there whatever its cache, and no
    `provider.switched` is published for the move, since the user chose it. When it stops suiting
    (usage spent, the model refused, a cyber refusal, signed out, or an account of another
    provider than the model's) the account order takes over as for any chat, and the chat returns
    to its account once it suits again. Other chats keep the order, so they still roll onto it when
    earlier accounts run out. Subagents and spawned threads start with their parent's account
    (`insert_session`). It lasts until the user picks Auto. Made for keeping one security chat on a
    Cyber Verified account while the rest use up another account's window.
  - Retry a cyber refusal once (Settings > Execution > Turns, `retryRefusals`, off by default;
    `session::turn::refusal_retry`). When no verified account takes a refused conversation, a cyber
    refusal or one naming no policy area loses its reply and the turn sends `.` as a nudge, the
    same request again in all but that. Answered, the `.` stays in the history; refused again, it is
    deleted (`Store::discard_prompt`) and the second refusal ends the conversation as the first
    would have. One retry per refusal: an answered step lets a later refusal be retried again.
  - Accounts on different plans see different models. A refusal saying the plan lacks the model
    (Anthropic's 429 "Usage credits are required for this model", Codex's "not supported when using
    Codex with a ChatGPT account"; `Error::plan_lacks_model`) is never retried with backoff: the
    account is passed over for that model for six hours (`Engine::unserved`) and the step goes to the
    next account at once, as for spent usage, while the account stays in use for every other model.
    Codex lists are fetched for every ChatGPT account and the catalog shows what any of them offers;
    the first account in order to offer a Daybreak program names the entry, and each request carries
    the program of the account it is sent from (`Offers::fit`).
  - Anthropic's Fast mode (`<id>-fast`, `speed: fast`) is billed apart from a plan's usage: usage
    credits on a sign-in, or a key's API credits. Max and Ultra plans include monthly API credits
    ($100 and $200) that only a key from the Console organization linked on claude.ai can spend, so
    an Anthropic API key can be marked Fast mode only (`Account::fast_only`, `fastOnly` on
    `PATCH /providers/anthropic/accounts/{account}`). Such a key serves only Fast models, and while
    any can, a Fast request goes to one in the user's order before any sign-in
    (`Engine::speed_suits`); it is never the fallback credential nor `Credentials::api_key`. Moving
    onto or off one publishes no `provider.switched`. "Fast mode is not enabled" and "credit balance
    is too low" count as the plan lacking the model, so the next key or sign-in takes the request.
    When no account can run Fast but one can run the base model, the turn runs at normal speed
    (`slow_when_unserved`: the base model's entry under the chosen id, without Fast's fields) and
    publishes `provider.slowed` once per conversation while the engine runs. A compaction on the
    conversation's own model is asked the same way (`action_model` follows the account first), so it
    is not refused, and the instructions never flip between the two models. Its `ultra` is true
    when a sign-in's `/api/oauth/profile` reports `rate_limit_tier` `default_claude_max_20x`, and the
    notice then says how to spend the plan's API credits. A sign-in whose Fast mode is on but whose
    usage credits are spent may answer 429 instead (Claude Code reads
    `anthropic-ratelimit-unified-overage-disabled-reason`); that is still read as a usage limit.
  - Accounts also differ on cybersecurity: Anthropic's Cyber Verification Program changes what an
    account's safety filter refuses. No Anthropic endpoint reports membership (the OAuth profile,
    account, roles, policy limits, usage and Messages headers were compared for an enrolled and an
    unenrolled account, October 2026), so the user marks such accounts in Settings
    (`Account::cyber_verified`, `PATCH /providers/anthropic/accounts/{account}`). A reply the filter
    ends (`StopReason::Refused`) whose policy area is cyber, or that names none, is deleted with
    whatever it streamed and the step goes to the first verified account that has usage left
    (`Engine::leave_refusing_account`). The chat is then set to that account as `/account` would set
    it (`Session::account`, published as `session.updated`), so only that chat moves, `/account`
    shows where it went, it stays there across restarts, and its subagents and spawned threads start
    there; every other chat keeps the user's order. In memory, only verified accounts suit that
    conversation from then on, so neither a cold cache nor `/account auto` moves it back to an
    account whose filter would refuse it again while the engine runs. Before choosing, a verified account no response has reported on
    since the engine started has its usage read from `/api/oauth/usage`, so a spent one is never
    tried. With no verified account free, the refusal stands on the account that made it and the
    conversation keeps its account and cache. When every verified account refuses, the last refusal
    shows. A refusal in another policy area stands on the account that made it: retrying those until
    one account lets them through would only be dodging the filter. OpenAI's Daybreak is a model
    (`<id>-daybreak`), not an account, so a Codex refusal always stands and the user picks the
    Daybreak model themselves; only Anthropic accounts can be marked.
    A compaction summary the filter refuses the same way is asked of a verified account too
    (`Engine::leave_refusing_account_for`), and the conversation's next turn follows it there with
    the same notice; a summary failing on the refusing account would leave the conversation too
    long to go on.
  - Reasoning signatures and encrypted reasoning validate only for the account that made them, so
    each reply records its account (`message.account`, migration 38) and reasoning signed by another
    account is omitted from requests, as another model's is. A reply from before accounts counts as the
    account stored under the provider's name. The WebSocket pool keys connections by their
    headers, so a new account opens its own socket and sends the full history once.
  - Settings lists a provider's sign-ins, and the API keys beside them, with their five-hour and weekly
    use; each can be renamed, moved up or down, or signed out, and signing in again adds another. An
    Anthropic account can be marked Cyber Verified, and an Anthropic key Fast mode only. Settings > Usage shows each
    account's plan usage (the shell's `provider_usage`, through `Engine::account_credentials`), and
    the context meter's usage popover shows the account the chat's next turn would use.
- Reply throughput uses `message.generationMs`, persisted in migration 37 and published with the
  completed reply. The engine measures each response with a monotonic clock, from its first
  frame (Anthropic's `message_start`) to its last content event. Claude may hold a reply's text
  back until all of it is written (seen on Opus 5.5 after tool results: thinking with no text, then
  every text delta in one burst), so timing from the first content block gave rates like 528000
  tok/s; migration 55 clears those (under 50 ms for 200 or more tokens). Initial request waits,
  trailing usage and stop frames, retry backoff, tool runs and subagent waits do not extend it.
  The footer divides that reply's reported output tokens by the measured duration, not its wall
  time or a reasoning part's absolute timestamp. Old replies and zero-duration samples show no
  rate. This is observed stream throughput, not a provider-side benchmark; buffered delivery can
  still distort it.
- One-shot requests (titles, summaries) on a reasoning model run at its weakest level with
  4096 tokens of thinking room on top of the answer's own (a budget level adds its budget),
  within the model's output limit; a budget that cannot fit is dropped.
- OpenAI caching is automatic, keyed by routing: every request of a conversation carries
  `prompt_cache_key` (and on Codex the `session-id` header) = the root of its session tree (API
  key and Codex routes alike, after opencode v2's affinity), so its steps and turns stay on one
  cache and so do the sessions that start from its history: a worker or spawned thread uses its
  parent's root, a fork its source's (`session.cache_root`, migration 41, set when the fork is
  copied). The Responses WebSocket and its `previous_response_id` continuation stay keyed by the
  session itself (`Request::connection`), so two sessions never share a continuation. Title and
  compaction requests carry none.
- Cache-prefix diagnostics (`session::turn::cache_watch`, after opencode v2's): each request is
  hashed as sent, after masking, by segment: the tool definitions, each `# ` section of the system
  prompt, each message. The last request's hashes are kept per session in memory. When a reply
  reads less than half as much from the cache as the previous request held in all (from 1,024
  prompt tokens), one `drift:` line names the session, the cached and expected tokens and the first
  segment that changed, or says the cache expired when none did and five minutes or more passed,
  or that the provider dropped it. A compaction starts the session over. The reason is kept on the
  reply (`message.cacheMiss`, migration 47) and the context meter shows the newest since the last
  summary as "Last cache miss".
- Prompt cache warming (`session::turn::warming`, engine setting `promptCache`, Settings >
  Execution > Prompt cache, off by default, after opencode v2's warming plugin). After each real
  request of a conversation (never a worker), its loop restarts: every interval (default 4
  minutes, 1 to 59) until the window (default 30 minutes) has passed it sends the request the
  next turn would build (`step_request`, so the same system prompt, tools, history, reasoning
  and cache key) with a transient prompt last (default: do no work, use no tools, reply OK) and
  tools off (`no_tool_calls`), on the same account. It skips an interval while a turn runs or the
  session is archived; a failure is logged and the next interval tries again. Nothing is saved;
  its cost is added to the conversation's last reply, the one whose cache it kept warm.
- One-hour cache (`Engine::hour_cache`): `cache_control.ttl: "1h"` on every breakpoint. On a
  Claude subscription it is on for every conversation, as Claude Code 2.1 does it, with its
  `extended-cache-ttl-2025-04-11` beta, until the account's last response says it draws on extra
  usage (`anthropic-ratelimit-unified-overage-in-use: true`, `Limits::overage`), where Claude
  Code drops to five minutes too. Elsewhere it follows the provider's "Cache for an hour" option
  (engine setting `providerOptions`, Settings > Providers > the provider,
  `session::turn::provider_options`) on the routes that take it for Claude: Anthropic by API key,
  Bedrock (`ttl` on `cache_control`, Claude 4.5 and later per the AWS prompt caching guide), Vertex
  (same field, Google's Claude prompt caching page) and OpenRouter (passed to Claude upstreams),
  since writes then cost twice the input price instead of 1.25 times. Never for a ChatGPT sign-in,
  and only for Claude models (`caches_for_an_hour`): Gemini on Vertex and GPT, Qwen or DeepSeek through
  OpenRouter keep their own lifetimes, and Qwen's breakpoints never carry an hour it does not take.
  GPT through OpenRouter on a model that bills cache writes (5.6 and later) is counted warm for 30
  minutes, as on OpenAI's own API.
  A worker starts at five minutes: most runs ask again well within it. Once its cache expires
  between two requests of the same run (the cache watch reports "Expired after", `Plan::cache_stretched`),
  the rest of that run asks for an hour on any route that has it, whatever the provider's option,
  since a long tool call that outlasted five minutes will likely do so again. Settings > Execution >
  Prompt cache > Subagent cache (`PromptCache::subagent`: `auto`, `5m`, `1h`) and an agent's
  `cacheTtl` front matter, which wins, force either. Idle gaps over five minutes were 21% of Kyle's spend in ten days; the meter still prices
  writes at the five-minute rate, since usage does not say which was written.
- Whether the cache is still warm (`Engine::cache_cold`) comes from the conversation's newest reply
  that reached the cache (`Store::last_cached_reply`): it is cold when there is none, when it came
  from another model or account, or when it finished longer ago than the cache lives (five minutes,
  30 minutes on OpenAI models that bill cache writes, whose cache lives at least that long, or an
  hour as above). Two things act only on a cold cache, when changing the prompt's start costs
  nothing more:
  - Accounts stay where the cache is. A new turn goes back to the account the last reply used while
    that account suits the model and conversation and its cache is warm (`stay_where_warm`), and a
    step moves to an earlier account in the user's order only once its own cache has gone cold
    (`switch_to_preferred`). Usage running out, a refusal or a plan without the model still move it
    at once. Switching mid-conversation rewrote the whole prompt on the other account.
  - Old tool results are cleared (`session::turn::clearing`, after Claude Code's microcompact): a
    step whose cache is cold marks older results `metadata.cleared` and the request sends
    "[Old tool result content cleared; if you need it again, fetch only the part you need, such as a grep or a ranged read]" in their place, without
    their images. The newest 10 results, results of 2,000 characters or less, and `skill`, `task`,
    `task_output`, `question`, `todowrite` and `read_thread` stay, and nothing is cleared unless
    at least 80,000 characters go. The parts are saved without an event: the transcript still shows
    the output, and the next requests start the same way, so the cache holds again.
- Tool search (`tool::tool_search`, engine setting `toolSearch`, on by default, Settings > Execution): on
  a model whose wire takes deferred tools (`Model::tool_search`, `catalog::tool_search_for`: Claude
  4.5 or later on Anthropic, Bedrock and Vertex; GPT-5.4 or later on OpenAI; on a ChatGPT sign-in
  the Codex model list's `supports_search_tool` decides), every tool of an MCP server with 10 or more tools or 10 KB
  of definitions is sent with `defer_loading: true` after the others (`Request::deferred_tools`),
  so it stays out of the model's context, and the cache breakpoint sits on the last tool sent
  normally, since a deferred one cannot carry it. A system prompt section ("Tools loaded on
  request", key `deferred`) lists their names by server, and the engine's `tool_search` tool loads
  them by a few words (ranked on name, server, parameter names and description, five by default,
  at most 20) or by `select:name,name`. Its result names them in `metadata.references`; the
  Anthropic wire sends that result as `tool_reference` blocks (`Request::tool_references`, only
  for names still deferred, else the text), with the `tool-search-tool-2025-10-19` beta, and the
  subscription route renames them as it renames tools. This is Claude Code's client-side shape.
  Bedrock takes the beta in the body (`anthropic_beta`) and Vertex in the header.
  - A server whose tools are all deferred keeps its instructions out of the system prompt: the
    first `tool_search` this session that loads one of its tools appends them as a
    `<system-reminder>` (tracked in the session's shown set as `mcp:<server>`, so a compaction
    shows them again). A server with any tool sent up front keeps them in the prompt.
  - The OpenAI wire (API key and Codex) uses the Responses API's client-executed tool search, as
    Codex CLI does: `tool_search` goes as `{"type": "tool_search", "execution": "client"}` with
    Drift's description and schema, deferred tools are not sent at all, the model's
    `tool_search_call` item becomes a call of the `tool_search` tool, and its result goes back as a
    `tool_search_output` item whose `tools` are the loaded definitions (`defer_loading: true`, none
    when nothing matched). The API adds them at the end of the context, so the cached prefix holds.
    Loaded tools go as plain functions, not namespaces, so a replayed call needs no `namespace`. Not
    yet verified against a live account.
  - Other wires get every tool as before. Gemini has no equivalent (googleapis/python-genai#2185).
- Model makers' own APIs are catalog providers from models.dev (`llm::makers::ROUTES`, kept by
  `catalog::listed`), each on the adapter for its wire, after opencode v2's routes:
  - `meta`: Responses at `api.meta.ai/v1` (`OpenAi::sse`), never offered a WebSocket, which Meta
    does not take. Its hosted web search and image tools are not used.
  - `moonshotai`, `moonshotai-cn`, `kimi-code-plan-global` (`api.kimi.ai/coding/v1`) and
    `kimi-code-plan-cn` (`api.kimi.com/coding/v1`): Chat Completions with `prompt_cache_key` from
    the conversation, and tool schemas rewritten to what Moonshot's validator takes (an `enum`
    gets its `type`, tuple `items` and `prefixItems` become one item schema, `$ref` stands alone),
    as opencode's `moonshot` sanitizer does. Kimi's undocumented `reasoning_details` entries are
    not read or replayed; `reasoning_content` is.
  - `deepseek`: Chat Completions at `api.deepseek.com`.
  - `minimax`, `minimax-cn` and their Token Plans: Anthropic Messages at `/anthropic` (models.dev
    names it with `/v1`, which the route drops since the adapter adds `/v1/messages`).
  - `alibaba`, `alibaba-cn` and their coding plans: Chat Completions on DashScope, with the cap as
    `max_completion_tokens`, and Qwen models marked with `cache_control` on the system prompt and
    the last turn (opencode's Qwen policy); other models DashScope hosts get no breakpoints.
  - `zai`, `zai-coding-plan` (`api.z.ai/api/coding/paas/v4`), `zhipuai` and `zhipuai-coding-plan`
    (`open.bigmodel.cn`): Chat Completions with thinking kept across steps. A plan key bills the plan
    only on its coding endpoint, so each plan is a route of its own, as in opencode v2. Z.AI's
    models.dev toggle is not offered as a switch.
  - A maker with more than one route tags each in `GET /providers` with `family` (its main route's
    id, the maker's name, `plan`, `china`); settings lists the family as one provider with a tab per
    route. Each route keeps its own key.
  - DeepSeek, Kimi and Qwen get `reasoning_content` on every assistant message, empty when the
    reply kept none, as opencode sends it (`requireReasoning`).
  - Regions opencode reaches by setting (Alibaba's Hong Kong and US hosts) are a `baseUrl` in
    drift.json.
- Chat Completions routes (xAI, Z.ai, OpenRouter, LM Studio, Moonshot, DeepSeek, Alibaba) stream text and reasoning as
  they come, but gather tool calls whole by `index`, since gateways interleave calls' deltas, and
  hand them on after the stream ends, in index order, one start each. Each fragment as it arrives is
  a `Chunk::Generating`, which only the reply's generation clock reads, so tok/s for a reply that is
  only calls covers the time they streamed, not the burst at the end. A stream that ends (`[DONE]`)
  without ever giving a `finish_reason` is a failed reply: its calls are not run, as with any stream
  that ends without saying why.
  - A turn's `tool` messages go straight after the assistant message that called them; anything
    else in that user turn (the line introducing a returned image, a prompt steered in mid-turn)
    follows them as a `user` message, since these APIs refuse anything between calls and results.
  - Reasoning a model streamed as `reasoning_content` goes back to the same model, on the replies of
    the turn under way and nowhere earlier: Kimi, GLM and DeepSeek thinking models expect it there,
    and ignore or refuse it from earlier turns. The session draws that line
    (`convert::drop_earlier_reasoning`, at the prompt the turn started from), since on the wire a
    prompt steered in mid-loop and one sent after a Stop both sit beside the last tool results.
    Only finished replies give it; Anthropic never receives unsigned thinking.
- Local servers report their own models (`llm::local`). Every 15 s the engine asks LM Studio and
  Ollama at their default address or the one the user set; what answers replaces that provider's
  listed models (embedding and tool-less models left out). The provider counts as connected with no
  key while it answers, and `catalog.updated` tells the UI.
  - LM Studio (`/v1/models`, plus `/api/v0/models` for kind, context and tool support): the window
    is its loaded length for a loaded model and unknown (0) for one it would load with its own
    default, since it cuts longer prompts. An unknown window becomes known within a poll of the
    model loading; until then the composer's picker says so, since a turn planned without it cannot
    compact.
  - Ollama is asked only once `/api/version` answers with a version number, since another server on
    its port (a llama.cpp shim, say) would otherwise be taken for it. Its models come from
    `/api/tags`, each described once per installed build by `/api/show` (keyed by digest, so a model
    re-created under its name is asked again): its `capabilities` leave out a model without `tools`
    and mark `vision` and `thinking`, and its `thinking.values` (`low`, `medium`, `high`) become
    reasoning variants. Its window is the length it was trained for, else its Modelfile's `num_ctx`.
- Ollama, local and Cloud (`https://ollama.com`, key from `OLLAMA_API_KEY`), runs on its own
  `/api/chat` (`llm::ollama`), not its OpenAI-compatible `/v1`: only the native API takes
  `options.num_ctx`, and without it Ollama runs at a default that depends on the server's memory
  (4K below 24 GB of VRAM, 32K to 48 GB, 256K above, checked 2026-10 against docs.ollama.com) and
  silently cuts longer prompts. Every request asks for the model's catalog window
  (`Request::context_window`), so the window the session plans and compacts against is the one
  Ollama runs. A base URL ending in `/v1`, as older drift.json files and models.dev name it, is
  taken back to the root.
  - The reply is NDJSON. Text and `thinking` stream as they come; tool calls arrive whole and are
    handed on at `done`, with an id made up for each, since Ollama gives none. Results go back as
    `tool` messages naming the tool; images ride as base64 `images` on the user message; usage is
    `prompt_eval_count` and `eval_count`.
  - A full trained window can need more memory than the machine has (Ollama allocates it whole), so
    `contextLimit` in the user's drift.json holds every model of a provider to that many tokens, and
    fills in a window nothing reported.
  - Local Ollama is always listed (models.dev has no entry for it), so Settings > Providers has a row
    to set it up from before it answers. Its panel shows what Ollama has installed and saves its
    address and limit through `PUT /providers/{id}/server`, which writes `baseUrl` and `contextLimit`
    into the user's drift.json (dropping both when left at the default) and asks the server again
    before answering.
- The user's own `~/.config/drift/drift.json` may add or re-point providers:
  `providers: { "<id>": { name?, baseUrl?, apiKeyEnv?, contextLimit?, models?: { "<model>": { name?,
  context, output, images } } } }`. A known id gets its endpoint replaced (a gateway, a remote LM Studio) and
  any listed models added; a new id is an OpenAI-compatible route, keyless unless `apiKeyEnv`
  names its key. A project's drift.json cannot do this: a committed file must never send your key
  elsewhere. models.dev's own `api` field is ignored for the native routes, so only the user
  re-points those; `DRIFT_<ID>_BASE_URL` still wins for recorded runs. A subscription sign-in is
  never sent to a re-pointed route (its token and Claude Code or Codex identity would go to the
  gateway): such a turn refuses with 400 `config`, and an API key for that provider works.
- OpenRouter is a catalog provider (`openrouter`, from models.dev at the first refresh; the
  bundled offline snapshot does not list it). Its Chat Completions route caches Claude only with
  explicit `cache_control`: a top-level field for automatic caching, which OpenRouter supports only
  for some upstreams, or per-block breakpoints (at most four), which it passes to every
  Anthropic-compatible upstream, Bedrock and Vertex included (OpenRouter prompt-caching guide,
  checked 2026-10-01). Drift uses the per-block form, placed as the Anthropic adapter places it:
  the system prompt (sent as a text block) and the last text of each of the last two user turns,
  three breakpoints. A user turn there is the run of `tool` and `user` messages between replies,
  so in a tool loop the breakpoint lands on the newest tool result (its content sent as one text
  part to carry it), not back on the prompt that started the loop. It applies only to `anthropic/...` (and `~anthropic/...` alias) models on that
  route, and to `qwen/...`, which Alibaba caches only at the same breakpoints (`takes_breakpoints`);
  every other model is sent unchanged, since OpenAI, DeepSeek, Grok, Z.ai and Gemini 2.5+ upstreams
  cache on their own. With the provider's hour option on, the breakpoints carry `ttl: "1h"`. Each
  request names the conversation's cache key as `session_id`, which pins it to one upstream
  provider from the first request instead of after the first cache hit. Usage reads
  `prompt_tokens_details.cached_tokens` and `cache_write_tokens`. Verified with a recorded exchange
  against a local stand-in, not a live account.
- xAI caches per server, so its route sends the cache key as `x-grok-conv-id` (xAI's guide to cache
  hits). Z.ai, DeepSeek and LM Studio cache with nothing asked of the request; Ollama reports no
  cache use, so none is shown.
- GPT-5.6 and later bill cache writes at 1.25 times input. The Responses route reads
  `cache_write_tokens` out of the input, so the cost and the cache-miss check see them, and a
  one-off request (`cache_conversation: false`) on a model whose catalog prices cache writes above
  input (`Request::cache_writes_billed`) asks for `prompt_cache_options: { mode: "explicit" }` with
  no breakpoints, which writes nothing; OpenRouter does the same for `openai/` models. Not on a
  ChatGPT sign-in, which pays nothing per token.
- Tool calls keep the order the model issued them in, but not one at a time: a run of consecutive
  read-only calls executes together, a mutating call waits for everything before it, and reads
  after it wait for it (see the M1 guarantees). Foreground `task` workers run within their parent's
  call; background workers and other sessions run alongside. The shadow-index lock serialises
  snapshot captures per workspace only; two sessions or workers editing one source file take turns
  through `tool::lock` (below).
- The reply's leading run of `read`, `grep`, `glob`, `webfetch`, and read-only or background `task` calls
  starts while the reply still streams (`session::early`), each as soon as its block closes, provided its
  arguments fit the schema, every rule allows it without asking, and (for `task`) no `before_tool` plugin hooks
  are loaded. An unnamed write such as `bash` stops later reads from starting early but still allows read-only
  or background `task` calls in the same reply to start early and run alongside it (`tool::Tool::runs_alongside_write`);
  a named file edit or foreground writing call closes the early gate so later subagents wait for the edit.
  The step still admits each call as usual and takes the early result in its place; a reply that fails, is cut
  short or is stopped drops them all, stops and marks delivered any early-launched background task so it cannot
  wake the conversation as an orphan, and what an early read read counts as read only once its result is used
  (it ran against a copy of the session's read record). So reads and subagents overlap the rest of the reply
  without a broken reply's calls ever reaching the model.
  `edit`, `write` and `apply_patch` refuse existing files the session has not `read`, and `write`
  refuses one whose size or modification time changed since this run last read or wrote it (the
  model's own edits, patches and a formatter that rewrote nothing keep it current); every
  mutating call records what it changed in its part's metadata. A shell line that only reads and
  exits 0 counts too for each file it printed (`cat`, `type`, `head`, `tail`, `Get-Content`, and
  `sed -n '<range>p'`, which now also counts as reading; `command::files_read`), since GPT and
  Codex models habitually read that way before `apply_patch`. A printer whose output feeds a pipe
  (`cat a.rs | grep fn`) counts nothing, the model having seen only what the pipe let through. A
  line that moves directory first counts nothing, its paths no longer resolving from the workspace. The record is kept in
  `drift.db` (`read_file`, migration 26, removed with its session), so a file read before a restart
  may still be edited after it. Each read is stamped in id order (`id::stamp`, migration 27), and a
  fork or spawned thread is given the reads made before the first message it did not copy: the
  reads its copied history shows, and no others.
- Ids are `prefix_<16 hex stamp><8 hex random>`; the stamp is milliseconds shifted left
  twelve bits plus a per-process counter, so rows made in the same millisecond still sort
  by creation.
- The engine owns the one connection to `drift.db` and the migration ledger. The shell's
  `Store` borrows it (`drift_engine::store::Store::lock`) for its own tables until they fold
  into the engine at M4. `workspace` is already the engine's table.
- Loading messages is two queries whatever their number: the page of messages, then every part in
  that id range in one join (`with_parts_in`), so the shared lock is held briefly even on long
  sessions. A step loads only what a request can show (`request_window`): after a compaction, from
  the latest finished summary's kept tail (`Store::view_start`: the boundary's `tailFrom`, else the
  boundary) on, never the history already summarised; before any, all of it. A summary with no
  text stands for nothing, so then the whole transcript is loaded and the view reaches past it. It
  loads once per step (twice when it compacts first), and a compaction summarises from the same
  window; the loop check, the subagent outcome, closing unrun calls and the end-of-turn steering
  check load only the message or id they need (`Store::last_reply`, `Store::with_parts`,
  `Store::newest_prompt`).
  Together these do what opencode's `zz-prompt-row-scan` and `zz-prompt-context-bounds` overlays did.

## Failure-path contracts

Settled after the first external review of M1; each has a regression test.

- Terminal contract for a streamed response: the engine requires a stop reason (Anthropic
  `message_delta.stop_reason`, OpenAI `response.completed`/`response.incomplete`, Gemini
  `finishReason`, Chat Completions `finish_reason` then `[DONE]`). `message_stop` alone is
  not completion. A stream that ends without one is an error, not a completed message: its
  tool calls never run, and the turn retries like any transport fault. A `max_tokens` stop
  dispatches nothing either, since the call input may be cut short. Calls that will never run
  (after a failed, stopped, refused or cut-off reply, or queued behind a call that a Stop or
  "Deny and stop" ended) are closed as `error` with `Not run: <reason>`, never left `pending`, so
  the UI and the model's next request both see why. A call whose arguments did not parse as a JSON
  object fails before dispatch, and so does one whose arguments do not fit its tool's input schema
  (`tool::schema`: `type`, `required`, `properties`, `items` and `enum` are checked, other keywords
  pass, and a `null` for an optional property counts as left out); the result names every problem
  (`` `limit` must be integer, not a string``), so a wrong type is never read as missing.
  Before that check the input is repaired where its schema, built-in or an MCP server's, leaves
  exactly one reading (`tool::repair`, after opencode v2's repair plugin): JSON text for an object
  or array parsed, `"20"` read as a number, `"true"` and `"false"` as booleans, a lone value
  wrapped as a one-item array, `null` or `{}` sent for an optional plain field dropped, unknown keys
  dropped from an object closed with `additionalProperties: false`, nested fields, tuples, typed
  dictionaries and local `$ref`s followed six levels down. A union with more than one candidate,
  `anyOf` beside `oneOf`, an `enum`, a `const` or a nullable field is left as sent for the check to
  report. The repaired input is what runs, what plugins see, what is stored and what later
  requests replay, and a read started while the reply streams starts on it too.
- A reply the provider's safety filter ended (Anthropic `refusal`, Chat Completions and OpenAI
  `content_filter`, Gemini `SAFETY` and its kin, and Cloud Code's filter, which answers for an
  Antigravity model with a "This request was blocked by Gemini's filters" text part and ends the
  stream with no finish reason) runs none of its calls and stays `done` with
  `error: "The provider's safety filter ended the reply."`; the UI shows it with finish
  `content-filter`, so a refusal with no text never ends in silence. The calls' results, which
  later requests replay, say only that the reply stopped early and to rephrase the request.
- How a `done` reply ended when not by itself is typed: `message.ending` is `length` or `refused`
  (migration 25, which also marks earlier replies by their wording). The UI decides by it, never by
  `error`'s words, which are only for reading.
- A refusal keeps what the provider said about it in `message.refusal` (migration 39,
  `refusal_json`): Anthropic's `stop_details` category (`cyber`, `bio`, `frontier_llm`,
  `reasoning_extraction`, `general_harms`), explanation and `recommended_model`. No provider names
  the text that set it off, and Drift does not probe for it by resending trimmed requests: that is
  testing the provider's safeguards, against its usage policy. Instead the UI lists what was new in
  the refused request (`engine/refusal.ts`): the user's messages since the last reply that went
  through, with their attachments, or the calls whose results that reply had just read. When the
  suggested model is in the catalog it offers a retry on it, which sends "carry on" on that model;
  Drift never moves to it by itself. OpenAI and Gemini give no details, so only the list shows.
- An Anthropic content block or delta of a type the adapter does not know (server tools,
  citations, kinds added later) is skipped, not an error: nothing opens for it, so its deltas and
  stop fall on nothing and the reply goes on. Bedrock shares this.
- Gemini and Vertex Gemini send the original tool schema in `parametersJsonSchema`. Numeric enums,
  nullability and multi-type unions retain the execution contract; no string-enum conversion or
  first-type selection remains. Returned values are checked against that same schema.
- Gemini thought signatures belong to individual parts, including calls with no preceding thought.
  `PartSignature` updates the open part's `provider_signature`, persisted on `part` by migration 30
  and copied into forks. Replay wraps that block with its opaque signature only for the model that
  produced it, and Gemini places it on the original part, never on the first part or earlier thought.
  Gemini often ends a reply with an empty text part that carries only a signature; that part is
  replayed only to Gemini, since Anthropic, Bedrock and Vertex Claude refuse an empty text block.
  Other provider adapters unwrap the content without sending Gemini's signature.
- One-shot titles and compaction summaries require a normal `EndTurn` and no attempted tool calls.
  Length-limited, refused, context-exhausted, unknown and unterminated replies fail instead of
  publishing partial text. A failed summary leaves the previous valid model-visible context intact.
  While it is the session's last message the UI offers a retry: an undo to its boundary, then
  `/compact`, which commits the undo so the failed attempt is removed.
- A turn captures its workspace config, model/provider catalog, MCP tools and MCP instructions.
  Steering validates against that captured generation; new agents and models take effect on the
  next turn. Model-profile and agent changes rebuild the offer from the same captured tool set,
  so switching agent, model or reasoning level cannot introduce a newly connected server or its
  instructions. Retry switches resolve routes from the same catalog; credentials can refresh.
- A reply that stops at its output limit stays `done` but carries `error: "The reply stopped at the
  output limit (N tokens)."`, which the UI shows as `MessageOutputLengthError` with finish
  `length` (hidden once a later reply follows it). The turn does not end there, after opencode
  v2: a `continuation` part saved on that reply tells the model, replayed right after it, that
  it hit the output limit and must not apologise, recap or repeat itself but break the remaining
  work into smaller pieces, and the turn takes another step. The calls the reply finished writing
  run first, as any step's do; only the call the limit cut off is never run, and its error quotes
  the first 2,048 characters of the input it was writing and asks for smaller pieces (fewer,
  shorter subagents for `task`). A third stop at the limit in a row ends the turn with that ending,
  and its finished calls are closed unrun, since their results would never reach the model; a
  wrap-up step (tools off) ends as before. Any call a turn leaves unrun, because it was stopped or
  the reply could not be saved, is closed as an error saying why (`settle_unrun`), never left
  pending. A worker follows the same rule, so one whose third
  reply is still cut off reports `incomplete`.
- A turn Drift stopped in the middle of starts again when Drift does (`session::turn::resume`,
  engine setting `resumeTurns`, Settings > Execution > Turns, on by default, after opencode v2's
  execution claims). A top-level turn writes a `turn_claim` row (migration 43) when it starts and
  removes it when it ends, a Stop included, so a row left at startup means Drift stopped, not the
  user. The rows are read when the store opens, before any turn can start, so a turn the user starts
  while startup recovery still waits is never taken for a cut-off one. After workers are recovered, each such conversation that is not archived gets an
  engine-made prompt (a `continuation` part, folded in the UI as "Resumed after Drift restarted")
  saying Drift restarted mid-turn and that interrupted calls may or may not have taken effect and
  must be checked before repeating one, and its turn starts on its saved agent, model and level.
  The row counts resumes, so a prompt is resumed at most twice; a third restart, or the switch
  off, only removes the row.
- Background workers cut off by a restart start again too, under the same switch (2.4.0, after
  Kyle found workers that never came back). At open, before anything runs, a background worker
  still `queued` or `running` is queued again and its `restarts` count (migration 46) raised,
  at most twice; once the servers are up, before turns resume, each is admitted again on its own
  conversation with a `continuation` saying Drift restarted and to check what interrupted calls
  did, waits for a slot like any worker, and reports to its parent when done. A worker whose
  owner was stopped since it launched, a third restart, or the switch off ends it interrupted,
  waking no one, as before. A resumed parent turn is told its restarted workers will report, so
  the model does not launch them again (it did, before). A foreground worker is not restarted:
  its launching call gets the interrupted result, which now names its `task_id` so the resumed
  parent continues the worker's conversation rather than starting over.
- Output limit and thinking budget are computed together (`turn::budgets`): the output never
  exceeds the model's own limit; a thinking budget may raise it past the usual 32,000 cap but always
  leaves 1,024 tokens for the answer; a larger budget is reduced to fit, and one that cannot reach
  the 1,024 minimum is dropped. A 32,000 budget on a 32,000-output model sends 32,000 with a
  30,976 budget, never 33,024. A model with no output limit but a known window asks for the same
  reply room (a quarter of the window, at least 1,024), since a server such as vLLM refuses a
  request whose reply could not fit. The composer's model picker marks a model whose window is
  below 16K (`SMALL_CONTEXT`) as too small for most tasks: the system prompt and tools barely fit,
  and compaction cannot help with that.
- **Reasoning levels.** Each catalog model carries `variants`, derived once in `catalog.rs` from
  models.dev's `reasoning_options` (what opencode reads too) and nowhere else: an `effort` option
  becomes one variant per value (`null` is `none`), a `budget_tokens` option becomes `high` (half
  the most) and `max` (the most, capped by the model's output and 31,999). On Claude routes a
  listed budget wins over an effort, because Claude's effort means adaptive thinking, which only
  the newest models accept and they list no budget. Elsewhere the effort wins. A toggle-only model,
  or one with no options, has no variants and no picker.
- **Long-prompt prices.** models.dev's context `tiers` and `context_over_200k` become
  `Cost::tiers` (`above`, then the four prices; one left out is the base price). A request is
  priced at the largest tier its prompt passes, the prompt counting cached input too, as opencode
  prices it (`Cost::at`), so long sessions on Gemini Pro, Sonnet 1M or GPT long context are not
  under-reported. A mode that sets its own prices drops the base's tiers.
- **Modes (fast, ultrafast, flex, pro).** models.dev's `experimental.modes` become entries of their
  own, as opencode lists them: `claude-opus-5-5-fast` "Claude Opus 5.5 Fast", `gpt-6-astra-ultrafast`
  "GPT-6 Astra Ultrafast". Each is the base model at the mode's prices (a price the mode leaves out
  is the base's) with a `mode` (`ModelMode`): the base id sent on the wire (`Model::wire`), and the
  body fields and headers to send. Every adapter lays the fields over its own body, objects merged
  key by key (`speed: "fast"` on Claude, `service_tier: "priority"` or `"ultrafast"` on OpenAI,
  `reasoning.mode: "pro"` beside the effort), and a mode's `anthropic-beta` joins the route's own in
  one header, subscription betas included. Small jobs (titles) never pick a mode: `flex` is cheap
  because it is slow. The bundled snapshot carries the modes, and the cache file was renamed
  (`models-2.json`) so a cache an older build wrote, which dropped them, is not read.
- A prompt names its variant; the engine looks the name up on the model each request, so a model
  without it asks for nothing rather than failing. The session keeps the last variant a prompt
  chose (`session.variant`, written in the admission transaction alongside the model): a prompt
  that names none, as every prompt the engine sends itself does (worker results, question
  answers), runs at the session's; a prompt that sends `variant: null` clears it. A subagent's
  first prompt and a branch's seed carry the parent's or source's variant, and switching a
  waiting retry to another model may name one (`POST /sessions/{id}/retry {model, variant}`),
  which the session then keeps.
- A level switch keeps the prompt cache on models that take a per-message effort
  (`Model::effort_updates`, derived when the catalog loads, after opencode v2: Claude Opus 5 and
  every Claude 5.1 or later on Anthropic's own route, GPT-6 or later on OpenAI). There the
  request's top-level effort stays at the level the session's instruction baseline began with
  (kept beside the baseline as its `effort` row), and each switch since is an `effort_update`
  part saved on the prompt that made it, stamped with the baseline's generation and replayed
  where it was (`session::turn::effort`). On the wire it is an empty `role: "system"` message
  carrying `output_config.effort`, with the `mid-conversation-output-config-2026-07-01` beta, or
  a Responses `configuration_update` input item (both confirmed in the providers' docs on
  2026-10-19). Any other model, a budget variant or no level gets the current level at the top
  as before and no marks; an undo past a mark takes it away with its prompt, and a compaction or
  committed undo starts a new baseline at the current level. Bedrock and Vertex Claude are not
  included until their routes are confirmed to accept the beta.
- Newer Claude request features (`ClaudeFeatures`, derived when the catalog loads, after opencode
  v2's rules, on Anthropic's own route only; each confirmed in Anthropic's API reference on
  2026-10-19):
  - On Opus 4.8 and every Claude 5 or later, the engine's own notes (instruction updates, plugin
    context: `Block::Reminder`, never anything a user or file wrote, so attached text cannot pose
    as one) go as a `role: "system"` message right after the user turn they rode on, without the
    `<system-reminder>` wrapper. A turn holding nothing else keeps the note in place, since a
    system message must follow a user turn or tool results. Older models and every other wire get
    the wrapped text as before. Agent-switch reminders are still text in the prompt.
  - On Claude 5.1 or later, a request with thinking sends `block_binding:
    {prefix_mismatch_behavior: "drop_block"}` (beta `thinking-binding-controls-2026-08-01`): a
    thinking block the API no longer accepts, because its prefix changed, is dropped instead of
    failing the turn with a 400.
  - `between_tools` thinking (think only between tool calls) is not a Drift variant: no catalog
    entry offers it and it does not map onto a level. v2 only passes it through when a caller asks.
- Each wire sends a variant its own way:
  - Anthropic, Bedrock and Vertex Claude: a budget is `thinking: {type: "enabled", budget_tokens}`;
    an effort is `thinking: {type: "adaptive", display: "summarized"}` plus `output_config.effort`
    (summarized, since those models otherwise return their thinking blank).
  - Gemini: `thinkingConfig.thinkingBudget` or `thinkingConfig.thinkingLevel`, with thoughts included.
  - OpenAI: `reasoning.effort` with an automatic summary.
  - OpenRouter: `reasoning: {effort}` or `reasoning: {max_tokens}`. xAI, Z.ai and LM Studio:
    `reasoning_effort`; a budget has no field there, and those routes are never given one.
  - Ollama: `think` is the level, `false` for `none`, `true` for a budget or for no level on a
    thinking model (its thinking otherwise comes mixed into the answer, or not at all).
    Z.ai also always gets `thinking: {type: enabled, clear_thinking: false}`, so a turn's earlier
    reasoning is kept, as opencode sends it.
  - A maker's model whose models.dev entry offers a `toggle` gets the levels `none` (thinking off)
    before its others, and `thinking` (on) when it has no others, as opencode resolves them
    (`catalog::with_switch`). Moonshot: `thinking: {type}` for a switch, `reasoning_effort` alone for
    an effort (K3 always reasons). DeepSeek: `thinking: {type}` beside every level, with
    `reasoning_effort`. Alibaba: `enable_thinking`, with `reasoning_effort` or `thinking_budget`
    (budgets offered as on Anthropic's routes). MiniMax: `thinking: {type: adaptive}` or
    `{type: disabled}`, and no effort levels, since opencode offers MiniMax only its switch.
- With no level picked, the catalog decides what a request still asks for (`catalog::default_reasoning`,
  `verbosity`, `shows_thinking`, `sampling`), as opencode does: an OpenAI reasoning model that
  offers `medium` runs at it (its own default), so summaries come back; GPT reasoning models other
  than Codex get `text.verbosity: low`; Gemini reasoning models get `thinkingConfig.includeThoughts`.
  Sampling the makers tune for is sent on models that take it, read from the catalog family:
  Kimi (1.0 and top_p 0.95 when thinking, else 0.6), GLM (1.0), MiniMax (1.0, top_p 0.95,
  top_k 40) and Gemini from 2.5 on (by release date) but not Lite (1.0, 0.95, 64). Chat Completions has no `top_k`, so it is
  not sent there. Claude gets none.
- Only valid completed blocks are replayed. An aborted message keeps its finished text; its
  unsigned reasoning and any call cut off mid-stream are dropped, along with the results those
  calls would have needed. A call whose arguments never parsed is answered with the parser's own
  complaint and the start of what was sent, then replayed as the same call with `{}` and that
  error, so the next request differs and the model can fix the call instead of repeating it. A
  tool named in another case (`Read`) runs as the one offered tool of that name.
- Call ids are unique within a session: `Store::add_part` gives a tool call an engine id when the
  provider sent none or one the session already used (Gemini and compatible servers number calls
  from one in every stream, Kimi repeats `functions.read:0`), looked up through an index on the
  part's call id (migration 31). Tasks, spilled output and recovery all find a call by that id. The
  Anthropic wire (Bedrock and Vertex Claude too) maps any character outside `[a-zA-Z0-9_-]` to `_`
  on both the call and its result, so history from another provider replays there. Sessions
  stored before this can hold one id twice; replay (`convert::unique_ids`) suffixes a repeat
  (`call_1_2`) on its call and its result alike, so such a session still switches to Claude.
- Paths are resolved before anything looks at them: a leading `~`, `~/` or `~\` is the user's
  home (a name such as `~x` stays relative to the workspace), `..` folded, symlinks followed through
  the deepest existing ancestor, verbatim prefixes stripped. Permission asks and the
  read-before-write ledger see the real target. `read`, `glob` and `grep` inside the
  workspace are free; outside it they ask.
- Files that may hold secrets (`tool::sensitive`: `.env` and `.env.*`, `*.env`, `.envrc`, key and
  keystore extensions such as `.pem` and `.p12`, `.npmrc`, `.netrc`, `.git-credentials`,
  `credentials`, private SSH keys) ask to be read even inside the workspace. A name part such
  as `example`, `sample`, `template` or `dist` marks a committed template, which reads freely.
  `grep` skips secrets and says how many it withheld unless one is named as its path, which
  asks first; `glob` and directory listings still show their names. Every read path goes through
  `tool::read_ask`, @ mentions included. The shell is not covered: `cat .env` asks as a command,
  not as a secret read.
- A prompt's files are prepared before it is admitted (`session::attach`), for a new turn and a
  steered prompt alike:
  - An @ mention (a `file:` URL part) is read in as `<file path="...">...</file>` only where
    `read` would read without asking: inside the workspace and not a secret, or allowed by a rule
    or a session approval. Otherwise the file is not read and the model gets a note saying why and
    to use `read`, which asks. A denied path says a rule forbids it. Directories list up to 1,000
    entries; binary files and files that do not exist say so; text past 64 KB is cut at a line
    with the offset to read on from. Only one byte past that bound is ever read from disk. A
    mention read in full is recorded in the session's read ledger once the prompt is admitted (a
    refused prompt showed the model nothing), so the model can edit the file straight away; one cut short is not, since the model has not seen all of it. The stored part
    keeps the workspace path it was read from (`path`, set only by the engine; one a client sends
    is cleared), so its chip opens the file the way a file link in a reply does, and undo puts it
    back as a mention. The composer sends one part per `@path` that appears whole in the text, so a
    folder passed through while picking a file is not sent with it.
  - Every `data:` URL is taken apart and checked before admission: its MIME must match the part's,
    a text payload must decode to UTF-8 and an image payload must be valid base64. Anything else is
    refused with 400 `attachment` naming the file, never admitted and dropped later.
  - A steered prompt's files are judged against the model the running turn is on (updated when a
    retry switches it), not a model the prompt names, and the prompt is recorded with that model.
  - Text data URLs travel as text. Images go only to a model whose catalog entry says it reads
    attachments, PDFs (base64 data starting `%PDF-`) only to one whose entry says `pdf`, whole, as
    each wire's document block. Anything else (audio, video, a non-`file`/`data` URL), and an image
    or PDF for a model that cannot read it, is refused with 400 `attachment` naming the file, never
    dropped. The UI reports a model's PDF input from that same `pdf` flag, and still extracts PDF,
    text and CSV attachments to text before sending, which every model reads.
  - A pasted image is numbered at admission across its conversation (`Part::File.image`, so a fork
    keeps it and compaction cannot renumber it) and the model sees `[Image N]` right after it: a few
    tokens, no path. `save_image {image, path}` writes the bytes the user pasted to a file, asked
    and guarded like `write` (an existing file must be read and unchanged since); nothing is written until the model needs a file. Images pasted before this have
    no number and cannot be saved this way.
  - `GET /workspaces/{id}/files?query=` serves @ autocomplete: the same walk as `glob` (ignore
    rules apply, version-control internals never), directories with a trailing `/`, ranked by name
    prefix, name substring, path substring, then letters in order.
- `glob` and `grep` never descend into `.git`, `.hg`, `.svn` or `.jj`, and `grep` stops a
  file at its first NUL byte, so binaries produce no matches. A line that is not UTF-8 is shown
  lossily, as ripgrep prints it, so the rest of a Windows-1252 file is still searched.
- Text files are UTF-8 or UTF-16 (`tool::encoding`). UTF-16 is told by its byte order mark, or
  without one when at least half of its first 8000 bytes' units are ASCII (one byte zero) and none
  is a zero unit, which binary data almost always has. `read`, `edit`, `write`, `apply_patch`,
  @-mentions and instruction, agent and skill files decode it; the three writing tools write it back
  as UTF-16 in the same byte order, with its mark and line endings, and `read` tells the model so,
  since a shell rewrite would turn it into UTF-8 or garbage. `grep` reads UTF-16 with a mark (the
  searcher sniffs it) and skips it without one. `read` pages a file over 10 MB as UTF-8 only.
- `glob`'s pattern and `grep`'s `include` are one matcher (`tool::FileGlob`, the `ignore` crate's
  overrides, which is ripgrep's `--glob`, as opencode runs both): `*.ts` matches at any depth,
  `src/*.ts` only directly in `src`, `**` crosses folders. A Stop ends either walk.
- `read`'s negative `offset` reads the last that many lines (a file past 10 MB is counted first,
  a buffer at a time). Its `pages` ("3" or "1-5", at most 20) copies that range of a PDF into a
  smaller one (`tool::read::pdf`, the `lopdf` crate, pure Rust; Claude Code renders pages with
  poppler's `pdftoppm` instead, a tool Drift would have to ship), so PDFs up to 100 MB can be read in
  parts; a PDF over 10 pages must be. `pages` on anything else is an error. `webfetch`'s `offset`
  (a character position) returns a result's worth of the page from there and says where the next
  part starts.
- `read` loads a file whole up to 10 MB. Past that (a log, generated output) it reads the page
  in 64 KB buffers from the start, on a blocking thread that checks Stop between buffers. Each
  line keeps at most 8004 bytes, even while skipping to an offset, so a newline-free file never
  grows the buffer with the file's size. Memory holds one page;
  it gives no line count, which would mean reading the whole file, and says whether more lines
  follow. Such a file can be read but not edited: undo keeps nothing over 10 MB.
- Reading the same lines of an unchanged text file again answers with a one-line note pointing at
  the earlier result, as Claude Code does, with `metadata.unchanged` (the row says "unchanged"). The
  session's files remember each file's last page by a SHA-256 of its text, the lines asked for and
  the call (`SessionFiles::shown_page`, shared with speculative reads). The note is sent only while
  that call finished, its result is not cleared, and no undo hides it; a compaction forgets every
  page, and a restart starts with none.
- `grep` searches on several threads, as ripgrep does, and takes Claude Code's `Grep` options:
  `output_mode` (`content`, the default, `files_with_matches`, `count`), `-A`, `-B`, `-C`/`context`,
  `-i`, `-n`, `type` (ripgrep's file types), `multiline`, `head_limit` (default 250, 0 for all) and
  `offset`, beside Drift's own `include` glob. A default page also stops at 20 KB of entries and
  names the offset to go on from; an explicit `head_limit` gets the full 64 KB result. Results are sorted by path. It stops once it has one
  entry past the page (not for `count`, nor for a later page, which needs the whole search in
  order) and says more exist; then the entries are the first it found, not the first by path. It
  collects 20000 entries at most. A Stop ends the walk and the file search in progress.
- Bounds on `grep` and `glob` (`tool::search_walker`): each answers after 20 s with what it has
  and says results may be incomplete; folders named node_modules, target, dist, build, .venv,
  __pycache__, .next or .gradle are skipped, and at the top of a drive or the home folder so are
  Windows, Program Files*, ProgramData, AppData and $Recycle.Bin; the result names what it skipped.
  A `path` inside such a folder, or `include_ignored: true` (which also drops ignore rules), searches
  them. `grep` skips files over 10 MB unless `path` names one. When no read rule could refuse or
  ask (`Compiled::restricts`), `grep` checks nothing per file.
- Writers reserve canonical paths atomically across sessions and workers (`tool::lock`). File
  reservations deduplicate their complete path set. Tree reservations conflict with overlapping
  tree roots and every file beneath the root, regardless of the writer's workspace. A fixer in
  `C:/repo` therefore excludes writes to `C:/repo/sub/a.rs` from either a nested workspace or an
  approved outside-workspace write. Disjoint reservations can run concurrently; earlier conflicting
  requests take priority, and dropping a queued acquisition removes it without retaining any paths.
  File tools hold their reservation before computing the approval preview through approval,
  execution, formatting and history recording. Whole-workspace checks reserve the tree. Undo
  gathers all historical paths into one reservation, even across overlapping workspace owners,
  and holds it through marker commit or rollback. Stop can cancel undo's acquisition before any
  files change. Shell commands and external editors do not participate in these reservations.
- Checks use `platform::process::spawn_owned`. On Windows the child starts suspended, is assigned
  to its job and only then resumes. Adoption or resume failure kills and reaps the child instead
  of allowing unowned execution. Stop, timeout and normal completion terminate lingering descendants
  and wait for the whole tree to finish before history capture resumes. Windows cleanup polls the
  job's active-process count after releasing the parent handle; an exited parent is not proof that
  its descendants exited. A query failure retains the writer reservation, logs and retries rather
  than recording while writers may remain. Fixer changes are then recorded or restored before
  releasing the reservation.
- A file tool refuses to run if its files cannot be recorded first, or if its start cannot be
  recorded, and says so in its result. A whole-tree capture (a writing shell line, a writing MCP
  tool) that cannot be taken does not stop its call: tree changes are only observed, never undone,
  so the call runs and its result says what it changed was not recorded. A plain folder over
  `MAX_TREE_FILES` (50,000 files, counted by the size walk before git runs) is never captured
  whole: a drive or a home folder would keep `git add` busy for minutes. Nothing undoable is lost
  there, only the list of files a command changed, so its calls say nothing about it
  (`Capture::Skipped`). The verdict holds while the engine runs.
- A workspace that is a git repository's top folder has no limit, as in opencode: its shadow
  index starts as a copy of the repository's (`Snapshots::seed`, once per shadow repo), and tree
  commands read the repository's objects through `GIT_ALTERNATE_OBJECT_DIRECTORIES`, so files git
  has already hashed are neither hashed nor stored again, and `write-tree --missing-ok` lets a tree
  name them. Large files are found from what git lists as changed or untracked, plus those already
  left out, never by walking the tree. Blobs recorded for undo (`record`, file tools) are written
  without the alternates, so they always live in the shadow store, where the repository's own gc
  cannot drop them. A seeded entry holds the repository's converted content (line endings, filters)
  while a rehashed one is raw, so a file whose timestamp moved but whose content did not would read
  as changed; such changes are checked by hashing the file through the repository itself and
  dropped when it still matches (`unconverted_changes`). A folder inside a repository is captured
  as a plain folder, since the repository's index lists paths from elsewhere. opencode, by
  contrast, takes no snapshots outside a git repository at all, so it cannot undo even a file
  edit there.
- Stop ends a capture in progress and kills its git; the `index.lock` a killed
  git leaves is cleared by the next capture, which holds the only lock on that index. A result
  whose save fails is published as an error,
  never as a success the store lacks; a message whose terminal save fails stops the turn.
- What Drift says about a call, rather than what the call printed (a shell's exit code, a timeout,
  a stop, lingering background processes, a record that failed, formatters, diagnostics, checks),
  is added after the output for the model and listed in `metadata.notes` (`tool::add_note`). The UI
  takes those notes off the end of a shell's output and shows them under the shell box
  (`splitNotes`). opencode wrapped the same kind of note in a `<shell_metadata>` block that its UI
  printed as part of the output.
- A shell's output never sits whole in memory: the engine keeps its first and last 10 KB (`tool::spool`)
  and writes the rest to `tool-output/` (at most 64 MB per call, kept a week); while it runs, the UI is
  sent only its last 4 KB every half second, and afterwards the stored result, about 21 KB at most. The
  line marking the cut is for the model; the UI shows it as a divider naming the size left out, with
  a link that opens the saved file (`splitOmitted`).
- Each failed attempt the engine retries stays in the transcript as an errored reply. The UI shows
  one retry line for the run instead of a box per attempt: an attempt with nothing to show that a
  later attempt followed is hidden, the reply being retried shows the line instead of its error box,
  and the line stays up ("Retrying - attempt #n") while the next attempt runs, until it shows output
  or fails too (`failedAttempt`, `retryInFlight`). If the retries run out, the last error shows once,
  and only until the session goes on: once anything follows a failed reply (a retry, a new prompt), its
  error box goes, and an attempt that showed nothing goes whole. A stop's "Interrupted" divider stays.
- Stopping a shell stops its descendants: a Windows job object with kill-on-close, a unix
  process group. Dropping the run future has the same effect as an explicit abort. A Windows
  shell starts suspended, joins its job, then resumes through its own process handle
  (`NtResumeProcess`). Finding its thread instead took a snapshot of every thread on the machine:
  about 115ms per command on the runtime's own thread, so sixteen agents running commands at once
  went from 1.9s per step to 1.1s when it went.
- `detach: true` is the one way out of that job (`tool/bash/detach.rs`): for a desktop app, a browser or
  page, or a service the user wants left up, which a command's job would end with the shell. The shell starts
  with no window, its own process group and out of any job around Drift (breakaway, when that job allows
  it; a unix session of its own), its output going to a log under Drift's temp folder. The call watches it
  for five seconds and returns what it printed: finished (what it started keeps running), failed with its
  exit code, or still running with its process id and log. Stop, the conversation and Drift closing never
  end it. The prompt points models here instead of WMI, scheduled tasks or `Start-Process` tricks, which
  agents used to get around the job and which opened a console window each time.
- What the agent starts (shells, background commands, checks, language servers, MCP servers,
  browsers) runs at below-normal priority (`BELOW_NORMAL_PRIORITY_CLASS`, unix `nice 10`), and what
  it starts inherits that. Drift's window and engine stay at normal, so a build on every core yields
  the moment they need a core: with 32 CPU-bound processes on 16 cores, a normal-priority probe's
  timer p95 went from 410ms late to 19ms and an engine request from 382ms to 15ms, as unloaded.
- The shell is `DRIFT_SHELL` when it names a file (bash, sh or zsh by name, else PowerShell);
  else Git's bash on Windows, found beside the `git` on PATH (`<root>/cmd`, `bin` or
  `mingw64/bin` lead to `<root>/bin/bash.exe`, since Git puts only `cmd` on PATH), then in Program
  Files, the per-user install (`%LOCALAPPDATA%\Programs\Git`) and Scoop (`%SCOOP%` or
  `~/scoop/apps/git/current`); else PowerShell 7 (`pwsh`), else Windows PowerShell 5.1
  (`powershell.exe`). PATH is read as it is now (`platform::process::which`), so a Git installed
  after Drift started is found. The tool text names the one it runs, and how to chain steps in it:
  `&&` in bash and PowerShell 7, `;` with an explicit `$LASTEXITCODE` check in 5.1, which has no
  `&&`.
- Bash gets its command in `DRIFT_COMMAND` and runs `export -n DRIFT_COMMAND; exec 2>&1; eval "$DRIFT_COMMAND"`,
  never as `-c <command>`. Git Bash (MSYS) reads its Windows command line by other rules than the
  ones Rust quotes for: `\\` came out as `\`, and only the first 8186 characters of a quoted
  argument arrived, so a long heredoc was cut short. Over 30 days of Kyle's conversations, 427 of
  the 454 heredoc commands that failed to parse had been changed this way, and 221 commands were
  silently cut. `eval` gives the same exit codes, `$LINENO` and errors as `-c`, and what the
  command starts never sees the variable. Commands may be as long as an environment value (32,767
  characters).
- Shells and background commands run without the variables Drift reads its managed keys from: each
  catalog provider's `env` list (cloud routes excepted: their variables are the cloud's own
  credentials, never an API key Drift manages), image providers' keys, the built-in web search keys and
  `DRIFT_CREDENTIALS_KEY`. Everything else passes through, the user's own tokens included. This is
  hygiene, so a command does not print a key by accident, not a security boundary.
- The Windows shell note also says Python's `open(path, 'w')` writes CRLF there, so `newline=''`
  keeps a file's line endings.
- `apply_patch` and the patch profile's instructions cover text written by hand, not every file
  operation: moving, copying or deleting files, binary files and generated output go through the
  shell. An earlier "the only way to create, change, move or delete files" left a GPT model
  refusing to move binary `.obj` files at all, since a patch cannot carry them.
- `edit`, `write` and `apply_patch` answer the model in one line, as opencode does ("Edited
  src/a.rs (+3 -1): 1 replacement.", "Created notes.md (40 lines).", "Patched 2 files:" then
  `A`/`M`/`D`/`R` and each file's counts), so a new 1,500-line file is not echoed back. The diff
  goes in the call's metadata for the UI: `diff` (edit and write) and `fileChanges`, one record per
  file (`filePath`, `relativePath`, `type` of add, update, delete or move, `patch`, `additions`,
  `deletions`); `files` stays the list of paths written, which formatters, checks and undo read,
  and `changes` is undo's own record of the write, merged in after the tool returns. The UI's
  adapter (`adaptToolFields`) maps native `path` (for read, edit and write only, never an MCP
  tool's argument) and `patch` to the names its rows, file actions and citations read, and
  `fileChanges` to apply_patch's per-file records, with a one-file patch's diff as its `diff`.
- `read` on a path that does not exist names up to three entries beside it whose names contain,
  or are contained in, the one asked for ("Did you mean one of these?"), as opencode does; both
  names must be three characters or more, so a file named `a` is not offered for every miss.
- Shell output is captured in bounded memory (`tool::spool`): stdout and stderr in arrival order
  (in bash one pipe, `exec 2>&1`, so lines written close together keep the order they were written in;
  two pipes read at once had shown a later error before an earlier line),
  whole while under 20 KB, then only the first and last 10 KB in memory with everything (up to
  64 MB) in `<data>/tool-output/<session>/<call>.log`. The result names that file and carries
  `outputBytes` and `outputFile`. A timeout or Stop keeps what was printed; the shell tool handles
  Stop itself (`Tool::stops_itself`), so the turn awaits its result rather than dropping it, and the
  call ends `error` with `stopped` or `timedOut` in its metadata.
- PDFs travel the same way: `read` returns one (up to 10 MB, known by `%PDF-`) instead of refusing
  it, and `webfetch` returns an image or PDF URL as the file rather than as text, whatever its
  content type. `webfetch` reads a body a chunk at a time and gives up once it passes 10 MB (or at
  once when `Content-Length` says so), so a huge or endless response never fills memory. A PDF
  (by content type or a `.pdf` path) may run to 100 MB, `read`'s own ceiling: one too large to
  attach is saved in the conversation's scratch folder under a name unique to the call, so
  parallel fetches never overwrite each other, and the model pages through it with `read`. It asks
  as a browser does (user agent and `Accept-Language`), since many sites refuse unknown agents, and
  when Cloudflare answers 403 with `cf-mitigated: challenge` asks once more as Drift, which often
  passes. Its own client follows redirects only within the URL's origin (scheme, host and port,
  plus the usual move from http to https on the same host):
  the user approved that URL, so a redirect elsewhere (another host or port, or down to plain
  http) is returned as text naming the target ("fetch it to follow it") and its own call asks. A catalog model reads PDFs (`Model::pdf`) when models.dev lists `pdf` among its
  input modalities, or, without them, when it takes attachments on a route whose wire carries a
  PDF whole (Anthropic, OpenAI, Google, Vertex, Bedrock). Each adapter sends its own shape
  (Anthropic `document`, OpenAI `input_file`, Gemini `inlineData`, Chat Completions `file`); a
  model that does not read PDFs gets a line instead. Files share the ten-file and 20 MB budget.
- Images reach the model (`tool::image`). `read` returns a PNG, JPEG, GIF or WebP (up to 32 MB,
  known by its bytes) as an image rather than refusing it as binary, and an MCP result's image
  content is kept instead of becoming `[image png]`, if it is one of those four formats within
  32 MB (an SVG or BMP is named, never sent); text resources are inlined. A resource blob that is
  one of those images or a PDF is attached, whether the server returns it from a read or embeds
  it in a call's result (`mcp::take_resource`), as opencode does; other binaries are named.
  Before it is stored, every returned image is checked against what providers accept
  (`image::normalize`, on a blocking thread). Every image is first decoded whole (`image::check`),
  a JPEG strictly through `zune-jpeg`: the `image` crate decodes JPEG leniently and draws corrupt
  entropy data (a frame mangled by extraction) that Anthropic refuses with "Could not process
  image", so such a file is dropped with a line saying it is corrupt and to re-encode it. Strict
  mode was checked on 2026-10-09 against baseline, progressive, grayscale, CMYK and 4:4:4 JPEGs and
  the Windows wallpapers: all pass. Then one within 2000 px a side and 5 MB of base64 passes
  unchanged; a larger one is decoded (at most 16384 px a side) and scaled to fit, then down by a
  quarter at a time, each size tried until one fits: an opaque picture as JPEG at falling quality,
  then PNG; one with transparency as PNG, then JPEG flattened onto white. webfetch still stops
  downloading at 10 MB, so its images never reach the 32 MB source limit. The
  result says so ("was scaled from 4000x3000 to 2000x1500"). An image that cannot be read,
  decoded or brought under the limit is dropped with a line saying why, as opencode does, since
  a provider rejects the whole request over one bad image. PDFs pass through. The
  turn moves the bytes into the content-addressed `blob` table (migration 21) as the call settles,
  so the part, its events and every transcript load carry only `images: [{mime, hash}]`. Each blob's
  messages are recorded in `blob_ref` (migration 22) in the same transaction; a fork copies its
  messages' references and a deleted message takes them with it (cascade), so maintenance drops
  unnamed blobs with an indexed lookup, never a scan of every part. Migration 23 backfilled the
  references for images stored before `blob_ref` existed, from the hashes in tool-call metadata. The request replays them after all of that
  turn's call results ("The <tool> call (<id>) returned this:" then the image), since providers
  want results first. `llm::prepare_images` loads them when a request is built and, newest first,
  keeps them until 20 (`MAX_IMAGES_SENT`) or 20 MB of image data (`MAX_IMAGE_DATA_SENT`) is
  reached, since providers cap both a request's images and its size (Anthropic: 100 images, 32 MB)
  and a rejected request would replay the same images forever; older ones become a line. The
  boundary moves five files at a time (`FILES_DROPPED_TOGETHER`), on a grid counted from the
  oldest, so the request's start stays the same while new images arrive instead of changing with
  each one; past 10 images in view, 38 of 41 requests had rewritten the whole cache. Only when the
  grid would leave nothing does it cut exactly at the fit. A model
  whose catalog entry does not take images gets a line for each, on turns and engine requests alike.
- A provider that still cannot read an image (`llm::Error::is_unreadable_image`: a 400 saying
  "could not process image", Anthropic's wording) would refuse every later request too, since the
  same images go out again. Once per turn the engine takes the newest images calls returned (as
  many as a request carries), drops those that fail `image::check`, or all of them when none does,
  from their calls' stored metadata with a line in each result ("the provider could not process
  it"), discards the refused empty reply and retries. A second refusal in that turn ends it. A
  conversation stuck on images stored before the strict check recovers on its next prompt.
- While a command runs, every 500 ms that it has printed more, its part is republished with
  `metadata.output` = the last 4 KB so far (`Spool::recent`), through the call's `tool::Progress`.
  That is shown, never stored: the saved part is the result, and the UI shows the result once the
  call ends, failed ones included. Progress goes out as a transient event
  (`Hub::publish_transient`): it takes a `seq`, so clients keep their order, but it never enters
  the replay window, so a noisy build cannot push real events out and force a resync. A cursor is
  stale only when an event after it was evicted, so the gaps transient events leave are safe.
- Every tool result reaches the model within 64 KB (`tool::spool::MAX_RESULT_BYTES`). `read`
  pages within it by itself (whole lines, at least one per page, with the offset to continue from)
  and a directory listing shows 1,000 entries and counts the rest. Anything else past the bound
  (MCP results, skills, fetched pages, tools yet to come) is cut to its first and last 10 KB in
  `run_call`, with the whole result in `<data>/tool-output/<session>/<call>.result.log` and
  `metadata.resultFile` pointing at it. A session reads files under its own
  `<data>/tool-output/<session>/` without asking (paths resolved first, so `..` cannot leave it);
  other sessions' output and the rest of the data directory ask like any path outside the workspace.
  The folders of the skills the session's config offers (`~/.agents/skills/...`, which `skill`
  names by absolute path) read and glob without asking too, as opencode allows skill directories;
  their secret files still ask, and nothing there is writable without asking.
- Processes a foreground command leaves behind (`cmd &`) do not outlive the call. Once the shell
  exits, output still in flight gets 500 ms; a pipe still open after that is held by a background
  descendant, so the call finishes with the shell's exit code, the descendants are stopped, and the
  result says to use `background: true`. A command with
  no time limit therefore cannot wait forever on a background process's inherited output.
- Prompt admission is one transaction (`Store::admit_prompt`). If it fails, the session's
  busy reservation is released and nothing half-written remains. The UI keeps a prompt's
  submission id until the engine answers for sure: a resend of the same draft after a lost
  answer (a network failure or a 5xx) reuses it and gets the original receipt if the first
  attempt landed; success or a 4xx refusal ends it, and a changed draft gets a new id.
  `Prompt.submissionId`  is
  optional and durable: the `submission` table records id, session, message and a hash of
  the payload. Resubmitting with the same id and payload returns the original receipt, even
  after a restart; the same id with a different payload or session is a 409. The id is checked
  again inside the admission transaction, so two requests racing with one id write one message:
  the loser gets the winner's receipt, or 409 if its payload differs. The UI sends a fresh id with
  every prompt.
- Only `done` and `aborted` assistant messages are replayed to the model. `error` and
  `streaming` rows stay in the transcript as audit history and never enter a request.
- Token refresh is single-flight per provider and fenced: the first turn to notice an
  expired token refreshes it, later turns wait and reuse the stored result, and the refreshed
  pair is written only if the stored credential is still the one the refresh started from
  (`Credentials::replace_if`). Every credential mutation (`set`, `remove`, `replace_if`)
  holds the same lock, so a sign-in or sign-out during the refresh wins and is never undone.
- A sign-in the provider refuses (401/403 on an OAuth token our clock still thinks is live: revoked
  or expired early) is renewed the same single-flight way, once, before any output, and the
  request is sent again on the new token, which the turn keeps for its later steps. A newer stored
  token (another turn renewed, or the user signed in again) is used without a refresh. If renewal
  fails, the reply's error is the provider's words plus "the sign-in has expired and could not be
  renewed; sign in again under Settings > Providers"; an admission-time refresh failure is 401
  `signin_expired` with the same text. A refused key keeps the provider's words
  ("the provider refused the credentials: ..."); "no credentials for this provider" now means
  there was nothing to send.
- The socket client never advances its cursor on a failed hydrate; it retries and keeps
  holding events. A `resync` that lands mid-hydrate folds into the same run. A `hello` from a
  different engine instance, or `close()`, discards held events and disowns any hydrate in
  flight. The app's hydrate (`hydrateFrom`) rejects when any load fails, and it clears every
  cached transcript first so open views refetch after a resync.
- Session listings page by `(updated_at, id)` keyset until a short page, so equal timestamps
  never skip rows; a snapshot is only authoritative when complete. Each listed session
  carries `running` and the client collects it across every page before setting status.
- The sidebar's listings are lean (`subagents=active`): threads, plus only the subagents whose
  newest worker is queued or running, which the sidebar shows under their thread. Opening a thread
  lists its own subagents (`parent=<id>`), and a remembered selection the listing left out is read
  by id. A lean snapshot purges a known subagent it left out only when its parent goes, and marks it
  idle, since leaving it out means its worker has ended. With 2,556 subagent transcripts beside 104
  threads, startup's listings went from 20 requests and 1.5MB to 3 requests and 38KB.
- Tool calls keep the model's order: a run of consecutive read-only calls executes together,
  a mutating call waits for everything before it, and reads after it wait for it.
- `DELETE /sessions/{id}` is the real purge (cascades messages, parts, todos, submissions). It
  takes the session's subagent sessions with it, at any depth; spawned threads are independent and
  stay. The archive purge (`?archived=true`) does the same in one write.
  `PATCH { archived: true }` only archives. The UI's purge coordinator calls delete and
  reports success only when the engine confirms.

Open, deliberately: one credential slot per provider (an API key and a subscription sign-in
replace each other; account profiles are M3 work), and the shell's `session_meta` archive
table still exists beside the engine's `archived_at` until M4 folds shell tables in.

## M2 behaviour

- **MCP.** Servers live in the engine's `mcp_config` table (`PUT /mcp/{name}` with a stdio or
  http config). There is no approval step: a saved, enabled remote server connects at startup, a stdio one when a
  workspace first needs it (see MCP per workspace), and either on demand through rmcp (an earlier approval gate was removed; migration 20 drops its column
  and key). A saved definition this build cannot parse (written by a newer Drift) never takes
  the others down: it is left out of startup and tool lists and shown as a failed row with an
  empty definition (`unreadable` on its status), which the editor can save over (trust cleared)
  or the user can remove; adding a server under its name is still refused, and its switches and
  connect are refused before anything is written, the manager disabling them. Their tools join
  the registry as `<server>_<tool>` (`mcp::tool::wire_name`: any character outside
  `[A-Za-z0-9_-]` becomes `_`, a name past 60 characters is cut, and a name that had to change,
  that would spell a built-in tool's (`task` + `output`), or that another server's tool spells too
  (`a_b` + `c` and `a` + `b_c`; `mcp::tool::wire_names`) ends in a hash of the
  server and tool, so no two tools share a name and `a.b` and `a_b` stay apart, while
  `my_server_search` stays readable; 60 leaves room for the
  subscription route's `mcp_` within providers' 64, so one odd tool name cannot get every request
  refused). A name once given is kept in `drift.db` (`mcp_tool_name`, migration 28) and never
  given to another tool, even while its server is away, until the server is removed or renamed,
  which frees its names: a server that connects later and would
  clash gets the hash itself, so no tool a transcript already calls is renamed. Two new tools that
  clash with each other are both hashed. Which server a tool came from is asked of the tool (`Tool::server`), never read back
  from its name; calls run without asking, as in opencode, unless a rule for kind `mcp` and pattern
  `<server>/<tool>` says ask or deny (a server's "always" then covers the whole server). Every save, disable, disconnect and remove bumps the server's
  generation; a connect that began under an older generation closes what it opened and
  publishes nothing.
- **MCP sign-in.** A remote server whose connect is refused with a 401 or 403 reports
  `needsSignIn`, judged from rmcp's typed error (`ClientInitializeError::is_authorization_required`)
  or, for HTTP+SSE, the stream's status, never from the error's wording. `POST /mcp/{name}/signin`
  returns `{url}` for the browser. rmcp does the OAuth work (protected-resource and
  authorization-server metadata, PKCE, token exchange and refresh); `mcp::oauth` serves the one-shot
  loopback callback on `127.0.0.1:<random>/callback` (waiting up to 10 minutes) and keeps the tokens
  as a keychain secret `mcp:<server>`, outside the provider list. Once the browser comes back the
  server connects, and every later connect uses the stored tokens, refreshed as needed; the status
  then says `signedIn`. `DELETE /mcp/{name}/signin` forgets them and reconnects signed out.
- Drift registers itself as "Drift" where the server allows dynamic client registration. A server
  that does not takes a pre-registered app in its config, `oauth: { clientId, clientSecret?,
  scopes? }` (upstream's shape): the sign-in uses that client id, sends the secret with the code
  for a confidential app, and asks for the scopes given, else what the server's metadata names. The
  store keeps the client id with the tokens but not the secret, so each connect sets the config's
  secret again before a refresh. Clients see `oauth` as `{ clientId, hasSecret, scopes }`; a
  `null` secret on save keeps the saved one for the same client id, an empty one clears it.
- A sign-in that does not finish (the browser returns an OAuth error such as `access_denied`, the
  token exchange fails, or ten minutes pass) is published as an `mcp.updated`: the server shows
  "Sign-in did not finish: <reason>" and still asks to sign in. The browser tab says the same.
- HTTP+SSE servers sign in too: rmcp's authorized client speaks only streamable HTTP, so a signed-in
  SSE server gets its access token, refreshed when due, as an `Authorization` header on the stream
  and on every message it posts.
- A rename carries the sign-in to the new name; a remove forgets it; a save that changes the URL or
  the app's client id forgets it, so tokens are never sent to another host or used by another app.
  The callback only works on the engine's host (see Sign-in below).
- **MCP transports and limits.** A server is `stdio` (with an optional `cwd`), `http` (streamable
  HTTP) or `sse`, the 2024 HTTP+SSE transport, which the spec has deprecated and rmcp no longer
  ships, so `mcp::sse` speaks it: a long-lived GET whose `endpoint` event names where to POST,
  replies arriving as `message` events. The endpoint must be on the configured URL's origin
  (scheme, host and port), since posts carry its credentials; any other is refused. It stays for
  servers that still need it; nothing new should use it. A stdio command is looked up on the PATH as it is now (`platform::process::current_path`):
  Drift's own PATH, then directories Windows has saved for the user and the machine since Drift
  started, so Docker, uv or Node installed while Drift runs are found without a restart. The
  server, the shell tool, checks and formatters all start with that PATH unless their own
  environment sets one; a command found nowhere fails as "<command> was not found on PATH".
  Relative and empty PATH entries are never searched, since they would resolve against Drift's
  own folder.
  Any of them may set `timeoutSeconds`: a tool call that runs longer fails, saying it may or
  may not have taken effect. Both fields are left out when unset, so older configs keep their hash.
  Each status carries `transport` (`stdio`, `streamable_http`, `sse`) and, once connected, the
  `protocol` version the server agreed to and its `era`; the MCP menu shows all three on each row
  ("Streamable HTTP · 2026-07-28 · stateless"). The era is a protocol version, not a transport, so
  `Transport` gains nothing for it.
- **MCP eras.** MCP 2026-07-28 drops the handshake and the session: no `initialize`, no
  `Mcp-Session-Id`; every request carries its protocol version, client info and capabilities in
  `_meta`, and the server answers `server/discover`. Over HTTP each request is one POST (headers
  `MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name`, and `Mcp-Param-*` for parameters the tool's
  schema marks `x-mcp-header`), answered as JSON or a stream that lasts only for that request; there
  is no GET stream and no resuming. rmcp 3.5 does all of this; Drift chooses the lifecycle
  (`mcp::lifecycle`, `mcp::attempts`). An HTTP server whose era is unknown is probed with rmcp's
  `Auto`: `server/discover` at 2026-07-28, and on a refusal (a JSON-RPC error, or a 4xx that is not
  401 or 403) or 10 s of silence the `initialize` handshake offering 2025-11-25, on the same
  connection. A stdio server is not: rmcp's 10 s is fixed, and a server still being pulled or
  installed on its first start (a Docker image, an npx download) answers the probe after it, by
  which time `initialize` has been sent over the answer; a 2026 server then refuses it as a
  duplicate. So stdio probes alone (`Discover`) within the 30 s start limit and, refused or silent,
  starts a fresh process for the handshake, which every 2026 server also accepts. HTTP+SSE servers
  predate the probe and always use the handshake.
- The era found is kept on the server's row (`mcp_config.era`, migration 24) and a reconnect starts
  in it (`Discover` or `Initialize`), so probing and the extra start are paid once per config. A
  save forgets it, and it is only written while the row still has the config it was found under. A
  connect in the kept era that the server refuses tries the other era (stdio) or probes (HTTP) at
  once and keeps the new answer; one that only timed out is not retried, so a stuck server is not
  waited on twice.
- Drift answers `roots/list` with the workspace a stdio connection runs in (none for a shared or
  remote one) and declines the other server-to-client requests, sampling and elicitation. A 2026-07-28 server asks for them in an `input_required` result; rmcp
  answers with the refusal and retries, and a server that keeps asking past rmcp's 10 rounds fails
  the call with "the server kept asking for input Drift does not give".
- **MCP connections.** A stdio server and a pre-2026 HTTP server keep a connection open (the
  process, or the session's GET stream) and are watched as below. A stateless HTTP server holds
  nothing open between calls, so it is not watched: a failed request is the only sign of trouble.
  A read-only call whose POST failed is asked again once on the same client; one that may have
  changed something is not, and the model is told so. Only when the client itself has ended does
  the call trigger the reconnect the watch would have.
- **MCP list changes.** A tool list that gives `ttlMs` (required from 2026-07-28) goes stale after
  it. When a turn is planned, each server whose list is stale is listed again (one short request,
  in parallel, at most 2 s each); a changed list publishes `mcp.updated` and the turn sees it. A
  failed re-list waits 30 s before the next. Lists without `ttlMs` are read once at connect. Tools a
  running turn holds are checked against the current list as for a reconnect (`behaves_alike`), so
  a re-listed tool that changed its input or safety hints is refused for the rest of that turn.
  `subscriptions/listen`, the opt-in stream of change notices, is not opened: it would hold a
  connection open per server for what the TTL already covers.
- **MCP resources and prompts.** While a connected server declares resources, turns are also
  offered `mcp_resources` (list, every such server or one) and `mcp_read_resource` (server and
  uri; text inline, image and PDF blobs as files the model looks at, other binaries named). Both
  only read, so neither asks. A server's prompts (listed at connect when it declares them) become
  slash commands named `server:prompt` in `GET /workspaces/{id}/config`, with their arguments as
  `arguments` (the UI's usage hint); `POST /sessions/{id}/command` has the server fill one through
  `prompts/get`, the typed words going to its arguments in order, the last taking the rest, and
  submits the text of its messages (502 `mcp` when the server fails).
- **MCP lifecycle (M3).** A turn's tools come straight from the connected servers when it is
  planned (`Engine::offered_tools`); there is no separate copy to fall behind. Planning waits up to
  2 s (`READY_WAIT`) for connects and reconnects already under way, so a server starting at the same
  moment is not briefly missing; a slower one joins later turns. Each connected server is watched
  (every second) for a transport that closed by itself, such as a stdio server that exited. It is
  then dropped from later turns, shown connecting, and reconnected with waits of 500 ms doubling to
  30 s, reading its row afresh each attempt; it stops when it connects or when its generation
  changes (save, disable, disconnect, remove), so a deliberate disconnect is never undone and a
  reconnect started under an old definition is discarded. A tool's own failure (`isError`) is not a
  lost connection. Saving an enabled server reconnects it at once (reload).
- **MCP per workspace.** A stdio server runs once per workspace that uses it, as opencode runs one
  per project: its connection is keyed by server and workspace (`mcp::Key`), started when a turn
  is planned there or the workspace's config is read (`Engine::start_workspace_mcp`), run in that
  folder unless the server sets its own `cwd`, and told that folder as its one root. Remote servers
  have one shared connection; a stdio server never has one, and a workspace never borrows another
  place's stdio connection, so a turn planned while its own is still starting goes without that
  server rather than run it in the wrong folder. The startup sweep starts remote servers only. The
  server's row reports one state across its connections. Connect, save, rename and enable take the
  active workspace (`?workspace=<id>`) and start the server there and in every workspace it already
  runs in; a stdio server running nowhere and given no workspace is refused (409 `workspace` on
  Connect; a save or enable just waits for a workspace). Connect and disconnect with
  `?workspace=<id>` are that workspace's choice: on there, or off there, remembered in
  `mcp_workspace` (only where it differs from the server's switch; the switch clears them all).
  A server is offered to a turn, started for a workspace and listed for its prompts and resources
  only where it is on (`ServerRow::on_in`); a remote server's shared connection ends once no
  workspace has it on. A disconnect with no workspace ends every connection
  and holds the server: no turn or workspace starts it again until the user connects it. As opencode
  keeps a project's servers while the project is open, a workspace's connection runs for as long as
  any client has the workspace open: each socket says which folder its window or device shows
  (`workspace.open`, sent again on every reconnect) and the claim ends with the socket
  (`Servers::set_open`). A workspace no client has open keeps its servers while turns, calls or
  config reads there use them and stops them 5 minutes after the last use (`mcp::IDLE`, swept each
  minute), so a browser or database session a server holds survives any pause in an open
  workspace. Removing a workspace stops its servers at once. The next use starts them again. A turn
  still holding the client keeps it until the turn ends.
- **MCP tools in running turns.** A server has one slot from enable to disable or remove, and every
  tool object made from it holds that slot and the client it was planned with. A call uses the
  slot's current client when it serves the same definition (same config hash), so a running turn
  follows a reconnect or reload instead of calling a dead process; otherwise it uses its own client,
  so saving a different command never moves a running turn onto a command it was not planned with.
  That client stays alive while the turn holds it.
- A call cut off by a lost connection is never replayed if the tool may change something: the
  model is told the call may or may not have taken effect and was not retried. A read-only tool is
  asked again, once, of the reconnected server if one comes within 10 s.
- Disable and remove close the slot: calls under way end with an error saying the effect is
  uncertain, every client the slot served is closed and its process tree killed, including ones
  running turns still hold, and tools captured before the disable refuse from then on. Re-enabling
  makes a new slot; tools captured before stay refused. A disconnect only takes the server out of
  later turns, like a save.
- **MCP lifecycle coordination.** One lock (`Servers::slots`) orders everything that decides which
  connection a server has: a save, disable or remove writes its row and bumps the generation in the
  same step (`Servers::change`); a connect reads the row and the generation together when it starts;
  and a finished connect publishes its client only if it is still the newest attempt at that
  generation. A connect therefore never pairs a new generation with an old row, or the reverse.
- Each connect is an attempt with its own cancel token. A user's connect for the same server, or any
  change to it, cancels the one in flight at once rather than letting it run to its timeout. The
  engine's own connects (the startup sweep, reconnects) never cancel anything: they skip a server
  that is live or already connecting, checked under the same lock as the start.
- The startup sweep (`connect_all_mcp`) begins every enabled server's connect at once, each in its
  own task, before the engine fetches the model catalog, so a server that is down or slow to start
  holds up no other and nothing else. It returns once every attempt is registered, so turns planned
  meanwhile wait for them (`READY_WAIT`, 2 s) as for any connect. Recovering interrupted tasks waits
  at most 15 s (`RECOVERY_WAIT`) for servers still connecting, then goes on without them.
  Starting (handshake or discovery) and `tools/list` each get 30 s; a server that misses either fails with a message
  saying which. A stdio server is owned by a process tree (job object on Windows, process group on
  unix) before it runs, as checks are (`spawn_owned`: on Windows it starts suspended, joins its job,
  then resumes), so what it starts at once (npx, uvx) is in the tree too, and a cancelled, timed-out or replaced attempt, or a dropped
  connection, takes the server's children with it. However an attempt ends, even when its caller is
  dropped mid-flight, a guard clears its record and wakes turns waiting in `wait_ready`, so nothing
  is left showing connecting. The start limit covers the handshake or discovery; a first connect
  that must probe gets 10 s more.
- Reconnect backoff carries across connections that drop again quickly: a server that crashes
  straight after each reconnect is retried at 500 ms, 1 s, 2 s and so on up to 30 s. Only a
  connection that held for a minute starts its next reconnects from 500 ms again.
- **Config.** `Config::load` reads `~/.config/drift/drift.json` then `<workspace>/drift.json`
  (project deny and ask rules first, so they win; project allow rules last, below the user's and
  Settings' rules), plus agents and commands from `~/.config/drift/agents`,
  `~/.config/drift/commands`, then the workspace's `.drift/agents/*.md`, `.drift/commands/*.md`, and
  skills (`config::skill_folders`, nearest first so a nearer skill shadows a farther one of its
  name): `.drift/skills`, `.agents/skills` and `.claude/skills` in the workspace and each parent up
  to the repository root, the folders `skillPaths` lists in either drift.json (relative to the file,
  or `~/` in the user's own), then `~/.config/drift/skills`, `~/.agents/skills` and `~/.claude/skills`. A `SKILL.md`
  counts at any depth up to six folders down, never inside `node_modules` or `.git`. Skill URLs, which
  opencode pulls at startup, are not fetched. Instructions, general first: `~/.config/drift/AGENTS.md` (else
  `~/.claude/CLAUDE.md`), then each directory's file from the repository root (nearest `.git`)
  down to the workspace, then what drift.json lists; in each directory `AGENTS.md` beats
  `CLAUDE.md`. A subdirectory's file below the workspace is not in the system prompt: the first
  `read` of a file under it appends it as a `<system-reminder>` (outermost first), once per
  session and again after a compaction summarises the read away. Reminders take at most half the
  result, the page fits in the rest, and one that does not fit is named for the model to read. A
  file is not shown when the same text was (by path or a hash of its text, so a copy under another
  name or one matching a system-prompt file says nothing), when the read was of it, when it is in a
  subagent's `workdir` or above (that prompt carries those), or when it sits under a `templates`,
  `fixtures` or `examples` folder (samples, not rules). Speculative reads share the session's shown
  set, so two at once never both show a file, and a thrown-away one takes back what it showed. What
  a session was shown is kept in `drift.db` (`shown_instruction`, migration 53: `path:` and a
  SHA-256 `text:` key, removed with its session, cleared by a compaction), so a restart does not
  show it again; a speculative read's showings are kept once its result is accepted. `GET /workspaces/{id}/config` serves the
  merged result. Front matter is `key: value` lines; `tools` may also be `[a, b]`, `- item` lines,
  or a `name: true|false` map (opencode's shape: `false` takes that tool away from all the rest,
  `true` changes nothing). `tools: []` means no tools; leaving it out, or `tools: {}`, means every
  tool. Tool names match in any case, so Claude-style `tools: Read, Grep` works. `drift.json` may hold `//` and `/* */`
  comments and trailing commas (`config::jsonc`). One that still cannot be parsed is named in
  `Config.problems`, and every turn in that workspace refuses with 400 `config` until it is fixed,
  because running without its rules would drop its denies; the UI shows the problem when the
  workspace config loads.
- A project's files are committed by others, so they stay inside the project. Its drift.json may
  list only relative `instructions` and `skillPaths`; absolute, UNC and `~` entries are refused
  (and logged) before anything is opened. Its skills, its instruction files (the AGENTS.md chain
  and nested ones), `.drift/agents`, `.drift/commands` and its drift.json follow links only while
  they stay inside the project (`config::discovery::confined`), never into `.git`, `.hg`, `.svn`
  or `.jj`, and never to a sensitive file. A link is resolved by reading where it points, so a
  target on another drive or share is refused unopened. A project drift.json that links outside
  is a config problem and stops turns until fixed. The user's home config is not limited.
- **Base prompts** (`session/prompts/<family>.txt` plus `shared.txt`, one per prompt family the
  catalog assigns). The GPT prompt (`codex.txt`) carries the lines opencode v2 gives only its
  `gpt-6-astra` prompt: act on "can you" and "help me", no partial result to save tokens, no
  tests for small reversible changes or that restate the code, no unprompted warnings or
  checklists, skills only on a real match, main point first without "X, not Y" framing. Drift has
  one GPT prompt, picked from the catalog rather than a model id, so they apply to every GPT
  model. The Claude prompt matches the surrounding comment density, as opencode v2's Anthropic
  prompt does. The `explore` description asks the caller for a thoroughness (quick, medium, very
  thorough), which its own prompt already adapts to.
- **Tool wording** (2.5.0). The shared rules and `bash` ask the model to prefer `read`, `glob` and
  `grep` for the repository's files rather than forbid `bash` for them, since a build log outside
  the tree or a pipeline is fine there. `bash` says to filter build and test output to the
  failures and summary, with the saved file for when all of it is needed. `edit` says how to insert
  (an anchor line in `old_string`, the anchor plus the new text in `new_string`) and that several
  edits go in one reply: calls run in the model's order, edits to one file one after another.
  `read` names `write` and delete as the calls refused on an unread file, and says reads issued
  together run at once.
- **Instruction baseline** (`session::turn::instructions`, after opencode v2's instruction deltas).
  The system prompt is built from keyed sources (`prompt::sources`), most shared first: the base
  prompt with the shared rules (`base:<family>`), a subagent's own prompt (`agent`), the skills
  and subagents lists, each MCP server's instructions (`mcp:<server>`), each instruction file
  (`file:<name>`), the environment, the model and the date last. A session's first request
  freezes them as its baseline (table `instruction`, migration 42: per source the hash it began
  with and the one the model last heard, texts stored once as blobs, kept through blob pruning,
  and a generation id). Every later request sends that same system prompt. Before each one every
  source is read once and hashed; a changed, added or removed source becomes one engine-made
  `instruction_update` part, saved on the last replayed message (the prompt being answered, or
  between steps after that step's tool results) and replayed as saved, so each request is a
  prefix of the next. The model reads it as a `<system-reminder>` with each source's new text, or
  that it no longer applies; it always rides in a user turn, never as developer or system context
  after a tool output, which the Responses API refuses (opencode #55389). A source follows
  configuration, not connection state: an MCP server still switched on keeps its last
  instructions while it reconnects, so reconnects and restarts announce nothing (#55529). A switch
  to a model of another prompt family, a finished compaction and a committed undo start a new
  baseline from current values, and an update made against an older baseline is left out of the
  request, so a carried tail can never contradict the new one. A fork or spawned thread copies its
  source's baseline and replays only the updates in its copied range, so its first request shares
  its source's prefix and a change the source heard later is still news to the fork; a worker
  gets its own baseline when created. The UI folds an update as "Instructions changed" with the
  sources named; the context meter counts it as system prompt.
- **Agents.** `build` and `plan` are built in. A project agent of the same name replaces a
  built-in. A session's `agent` is set on create or `PATCH`; its `tools` list filters the
  registry and its `model` is the default when the session has none. The filtered set is pinned
  for the run: a call to any tool outside it is refused before permission, snapshot or dispatch.
  - A subagent's prompt goes in its system prompt. A primary agent's prompt goes, in the request
    only, on the prompt that starts each run of that agent's turns (`prompt::remind_agents`, over
    the compaction view), so plan and build send the same system prompt and tools, a switch
    between them keeps the cached prefix, and a long custom prompt is sent once per run, not once
    per message. When compaction has summarised that prompt away (a summary standing for the whole
    turn still going), the summary's opening turn carries the reminder instead, so the agent never
    loses its instructions.
  - `read_only` (front matter `read_only: true`; `plan` and `explore` built in) offers the agent
    its tools as usual but refuses, before any ask, every call that would change something
    (`Tool::stays_read_only`): a writing tool, for a primary agent a shell line that is not only reads
    (`command::reads_only`; `git grep -O`/`--open-files-in-pager` runs a program, so it is not
    one; a read-only subagent such as `explore` runs any shell line, as opencode v2's explore does,
    since an interpreter or script that only analyses can never be shown to read, and its prompt keeps
    it to reading; the line is still asked about and captured for undo as any other), an MCP tool (a
    server's read-only mark is its own claim: enough to skip an ask, not to
    let a read-only agent act, unless the user trusts that server: a switch in its edit sheet, on
    for a new server, written with the save (`PUT /mcp/{name}?readOnlyTrusted=`,
    `mcp_config.read_only_trusted`, migration 29); a save that leaves it out keeps what the server
    had. A call is allowed only while the connection was opened from the definition saved now, so a
    connection left over from an older definition is not trusted. MCP servers live in `drift.db`,
    which a project cannot write), a `task` to a
    subagent that is not read-only.
    So `plan` can read git history with `bash`, delegate to `explore` and load skills, and still
    cannot write even if the model asks.
- An agent's front matter may set `permissions` (a YAML flow map such as `{ bash: { "git *": allow },
  edit: deny }`, JSON, or nested lines, with `*` as any kind) and a default reasoning `variant`.
  As in opencode, the last entry that matches wins, in the order written, so `{ "*": ask, "git *":
  allow }` allows `git status` and `{ "git *": allow, "*": ask }` asks. Rules from a Settings
  override resolve the same way. Both are kept as written (`Agent::permissions`) and reversed once
  in `Config::agent_policy`, so the Settings editor shows and saves them in the order the user
  wrote. drift.json and global rules are still first-match. Its rules are checked
  before the session's grants, so an agent's deny beats an "always" answer
  (`Permissions::decide_under`), and the variant applies when the prompt names none.
  `temperature`, `top_p` and provider `options` are ignored, so agents ported from opencode run:
  each is named once in the config's `warnings` (the UI shows it as a warning notice) and the
  model's own tuned sampling is used (`catalog::sampling`). An agent with
  rules that do not parse, or with an invalid Settings override, is marked with `problem`: its own
  turns, tasks, commands and actions are refused with that reason, every other agent runs, and
  the UI names it once when the config loads. A prompt cannot switch to it, mid-turn included
  (`pickable` checks `Agent::usable`), and a broken subagent is left out of the system prompt's
  subagent list, so the model is never offered it. A broken global agent or override never stops
  other agents or workspaces.
- Settings overrides an agent with exactly what the engine applies (`AgentOverride`): `prompt`,
  `model` (`provider/model`, or empty to inherit), `tools` (the tool names it may use), `permissions` and `variant`. The shell refuses to store any other field, naming it, and the editor
  shows the agent as the engine resolved it, in those fields only. An override's tool list is
  never empty, because on an agent an empty list means every tool: that would quietly lift
  `plan`'s read-only set. Reset restores the definition's own tools. Stored overrides from
  before keep only these fields when next saved.
- The composer shows, for agent, model and reasoning level, an unsent edit (a pick made in this
  browser and not yet sent), else what the session runs as next (what waits, else what the engine
  saved, and the session's model), else the global default. An accepted send clears the edits,
  so what is shown is what the engine runs. A prompt names its agent and level only when they
  differ from what the session runs as next, so an ordinary follow-up never names them and
  steers into the running turn. A level the chosen model does not offer is left out (the session
  keeps its own), never sent as null; null is sent only when the user picks Default.
- A prompt may name its `agent`; the composer sends it when it changes the session's. It must be a
  primary agent of the workspace (a subagent, an action or an unknown name is 400 `agent`),
  it is written to the session in the admission transaction, and that turn and every later
  one run as it until a prompt names another. Each message records the agent it was written
  under (a turn's replies the agent that turn runs as), so history keeps it after a switch.
- **Commands.** `POST /sessions/{id}/command` (`Engine::execute_command`) expands the template
  (`Command::expand`): `$ARGUMENTS` is everything typed, `$1`, `$2`, ... (any number) one argument
  each with the highest taking the rest, and a template with neither gets the arguments appended
  rather than dropped. Arguments split as a shell splits words (`config::split_arguments`): single
  or double quotes keep spaces. A template's `` !`line` `` becomes `` `line` (its output follows) ``
  in the prompt and runs as the turn's first call (`bash`, one engine-made call per line, in the
  same message as any other), through the bash permission check like the model's own: a reading
  line runs, `cargo publish` asks, and its output (or the refusal) follows the prompt as "The /name
  command ran `line`, which returned: ...". A delegating command cannot use them (400), since they
  run in the conversation. A template's `@path` naming a workspace file or directory is attached
  as an @ mention, read in under the same rules as one the user typed.
  The prompt also carries a `command` part (`name`, `arguments`) that the model never reads, so the
  transcript shows `/name arguments` as a command note instead of the expanded template or a plain
  message; earlier prompts that are a bare `/name args` naming a known command show the same way.
  Command front matter may name an `agent`, a `model` (`provider/model`) and `subtask`. The
  command is validated against the running config generation, the one its turn is then admitted
  with. An action agent is refused. As in opencode, a command's agent and model apply to its own
  turn only: the turn runs as them (its reply records the agent), but they are not written to the
  session (`Pick::sticky` false) and the turn does not follow the session's choices meanwhile, so
  the next prompt runs as before. Such a command needs the session idle (409 while a turn runs),
  because steering it in would switch the running turn. A prompt the user steers into a command's
  turn is the session's, not the command's: its files are judged against the session's model and
  agent, and from the next request (the newest prompt is no longer the one the turn began at) the
  turn follows the session again, so "now edit it" is not answered by a read-only command agent. With `subtask: true`, or whenever the
  agent is a subagent (a subagent never holds the conversation, whatever `subtask` says), the turn
  opens with an engine-made `task` call (`Bootstrap`) carrying the expanded prompt and the agent,
  so the worker is a foreground task owned, stopped and recovered like any other, and its answer
  reaches the parent as text. The user ran the command, so the worker records `reason: "user"`
  (`tool/task.rs` `launch_mode`) and the dock shows it as started by you. The command's model rides in that call's metadata
  (`commandModel`), read into `Context::command_model`; `task` has no model parameter, so the
  model can never send a worker to a provider of its choosing. MCP prompts (`server:prompt`)
  still fill from the server.
- **Skills** are listed in the system prompt by name and description, only when the agent is
  offered `skill` and only those no rule denies (`skill` rules by name), as opencode filters them;
  subagents a `task` rule denies are left out of "# Subagents" the same way. The `skill` tool
  returns SKILL.md's body, its directory and up to ten of the files beside it (walked as git lists
  them), and takes optional `arguments` that fill the body as
  a command template does. Every skill is also a command (`Command::skill`) unless a command of
  that name exists. Running one opens the turn with an engine-made `skill` call that passes
  through the same permission check as the model's own, so a denied skill never reaches the model.
  Engine-made calls are stored with `engineCommand` metadata and replayed to the model as the
  user's text (`/name arguments`) followed by the result, never as a call the model made.
- **Formatters.** After a mutating tool succeeds, the first formatter whose extensions
  match each written file runs. Built-ins (prettier, rustfmt, gofmt, ruff, black) apply
  only when installed, in the project's `node_modules/.bin` from the file's directory up (where a
  devDependency prettier lives) or else on PATH as a shell finds it (npm's `prettier.cmd`
  included), and only where the
  project uses them, looked for from the file's directory up to the repository root: prettier when
  a `package.json` names it or a prettier config exists, ruff with `ruff.toml` or `[tool.ruff]`,
  black with `[tool.black]`, rustfmt with `rustfmt.toml`; gofmt always. A global prettier never
  reformats a project that does not use it. rustfmt reads the file on stdin at the crate's edition
  (from the nearest `Cargo.toml`) and its output replaces the file through the staged writer, as
  every whole-file write the engine makes does, so the out-of-line modules it
  would otherwise follow are never touched. `drift.json` `formatters` can set a name to `true`
  (on without looking), `false` or `{ command, extensions }` with `$FILE`. Results land in the
  call's `metadata.formatted`; failures are ignored.
- **Checks.** The checks in `drift.json` `checks` run once per step, after all of the step's
  calls, over every file its edit, write and apply_patch calls wrote (a shell command lists no
  files, so it is not checked). Each is `{ command, extensions }`, or `false` to turn off one an
  earlier file set; there are no built-ins, because a linter or type checker after every step is a
  cost the user chooses. A command naming `$FILE` runs once per matching file (`eslint $FILE`); one
  without runs once for the step (`tsc --noEmit`), however many files it wrote. Runs go four at a
  time, each for at most 60 s, all within one 90 s budget for the step; a run the budget cuts off is
  `unavailable`. The program is found on PATH as a shell would, `.cmd` and `.bat` shims included,
  and runs in the workspace. A non-zero exit adds its output (at most 4 KB per run) to the step's
  last writing call, under "Checks reported problems after this step's changes", labelled by check
  and file, before the model's next request; a pass says nothing, and a check that cannot start or
  runs out of time is not mentioned to the model. Output identical to what the same check said last
  time in the session is named ("the same problems as reported before"), not sent again, so
  problems already in the repository do not fill the context step after step; a pass forgets it,
  and so do compaction and undo, after which the model may no longer have the full report.
  A check that changes a file the step wrote (a fixer such as `eslint --fix`) is announced as a
  formatter is ("A check then changed ..."), with the files in `metadata.checkChanged`. The files
  are captured around the checks as a writing call's are, and what a check rewrote is appended to
  the last writing call's change record, so undo chains it after the step's writes and puts the
  file back to before the step, rather than keeping it as someone else's edit.
  - The capture spans the whole check run (up to the 90 s budget), far longer than a file tool's.
    A change in that window to a file none of the checks runs over (by extension) cannot be a
    check's, so it is recorded as observed and undo leaves it alone, as it does what a shell
    command was seen changing. A change to a file a check does cover is taken as the check's:
    if the user or another session edits such a file while its checks run, undo puts that edit
    back with the rest of the step. Nothing in the file can tell the two apart.
  - A check whose command names no `$FILE` (`eslint --fix .`, `cargo fmt`) may rewrite anything,
    so when one runs the whole tree is captured, as for a shell command. Its changes to files the
    step wrote and a check covers are the check's, as above; any other file that changed is
    observed, named to the model ("files this step did not write changed too"), kept in
    `metadata.checkObserved`, and left as it is by undo.
  - When the files cannot be captured before the checks, their bytes are compared instead: a
    rewrite is still announced, listed in the call's `unrecorded`, and the result says undo cannot
    put it back. Every run
  is in `metadata.checks` (`check`, `status` of `passed`, `problems` or `unavailable`, `output`).
  Stop cuts the checks off with their whole process tree; the writes stand. Checks stand in for
  LSP diagnostics until those land (M4).
- **Project commands.** What a project brings runs only once the user has allowed it: a command a
  check or formatter names in the project's own `drift.json`, and a formatter program installed
  inside the repository (`node_modules/.bin`, found from the written file up to the repository
  root; `edit::format::project_programs`), since a cloned repository can commit one. The user's
  `~/.config/drift/drift.json`, built-in formatters run from PATH and a project's `false` need no
  say-so (as custom providers come only from the user's file, opening a cloned repository must not
  run what it names). A write such a command would run on asks, a permission card of kind
  `project-commands` listing the ones not yet answered; formatters are asked about after the call
  (`formatter prettier: C:\repo\node_modules\.bin\prettier.cmd (3f2a9c10)`) and checks at the step's
  end (`check lint: eslint $FILE`), each only for the files it runs on, and a write none of them
  covers asks nothing. Answers are per command line, and each command runs or not on its own line's
  answer: always is kept for the workspace (setting `trustedCommands:<workspace>`, the list of
  allowed lines), once allows those lines for the session, deny skips them for the session; refusing
  the project's formatter never stops its checks, nor the reverse. A program's line carries its
  package's version and a 16-byte hash (too long to match by padding a tampered package, though
  the card shows it) of the launcher, every file of the package it starts, the project's plugins
  and shared configs for it (`<name>-plugin*` and `<name>-config*`, scoped or not, in the
  `package.json` beside `node_modules`, since they load at run time) and every file of what those
  depend on, peers included (`edit::package::fingerprint`: the package is found where a symlink
  points or a shim names, `%dp0%`, `$basedir` or bun's `.bunx`, else `node_modules/<name>`;
  dependencies as Node resolves them). So a program replaced at the same path, upgraded behind an
  unchanged npm launcher, or edited in `node_modules` with its `package.json` left alone asks
  again. Each write fingerprints each program once, on a blocking thread, and the formatter then
  runs only a program whose line was just allowed; file hashes are reused while size and modified
  time hold, and each fingerprint replaces its launcher's cached set, so the cache never outgrows
  the packages in use. A plugin loaded by path, or the formatter's own config file run as code
  (`prettier.config.js`), is not covered. A refused project copy is skipped, never
  replaced by one on PATH, which may be another version. Built-in formatters from PATH and the
  user's own commands always run. Subagents take the answer of the session that delegated
  to them, along the same lineage as permission approvals, so a delegated task does not ask again.
  A permission rule of that kind (pattern `*`) allows them without asking.
- **Permissions** resolve in order: a deny rule (the workspace's `drift.json`, then the global
  policy), then "always" answers, then the other rules, then the operation's default. A deny comes
  first because "always" is kept for the workspace with no end: a `git push*` deny added after an
  "always" for `git push` still holds.
  - Policy evaluation is separate from an approval dialog. The defaults are opencode's: everything
    runs without asking except what reaches outside the workspace and files likely to hold
    secrets. Workspace reads, scratch access, searches, skills, delegation, fetches of public URLs
    (`webfetch`; one naming this machine, a private or link-local address or a local name asks, and
    a public name fetched unasked connects only to public addresses: one resolving to this machine or
    its network fails, telling the model to fetch again with `private: true`, which asks)
    and every MCP call (a read-only hint matters only to read-only agents) carry an
    allow-by-default request. Explicit deny/ask rules still apply; an unmatched default request
    produces no dialog.
  - Workspace edits (edit, write, apply_patch) allow by default too, since undo can put them back,
    except for files that would widen what the agent may do or hold secrets: `drift.json` anywhere,
    anything under `.drift/`, version-control internals (`.git`, `.hg`, `.svn`, `.jj`) and files
    likely to hold secrets (`tool::guarded`). Writes outside the workspace still ask.
  - A shell line runs without asking, writing or not, as opencode's default does, when no move out
    of the workspace is left in it, it uses no content searcher over a directory (`grep`, `rg`,
    `git grep`, `Select-String`, which would read `.env` too; the `grep` tool skips such files), it
    is not `git clean`, `git reset --hard` or `git push` (git's real subcommand, past `-C dir`),
    and every word stays inside the workspace and names no secret file: no variable or `~`, no
    path resolving outside (a drive-relative `C:x` included), a glob judged by the folder before
    its first wildcard, with `--flag=value` and `rev:path` judged by their path parts
    (`bash::why_it_asks`). The program and git's subcommand are read from the canonical command, as
    it runs: `FOO=1 git push` is a push, `LC_ALL=C grep -r` a search, PowerShell's `sls` is
    `Select-String`; every written word but the program is judged as a path, so an assignment such
    as `GIT_DIR=../other` asks too. A redirection is judged by the file it names, glued to its operator or
    not (`>~/.bashrc`, `2>../err`, `<>rw`, `</etc/passwd`; `command::redirect_target`), stream
    sinks such as `/dev/null` and `$null` excepted, and every target in `Ask::writes` is judged
    the same way. Any word that names something on disk is judged where it resolves, so
    `cat notes`, with `notes` a link out of the workspace, asks. A network path (`\\host\share`, which
    a URL's `//host/path` part becomes on Windows) is judged by its text and never looked up: Windows
    contacts the host for it, which blocked the turn, and with it Stop, for 20 to 40 seconds per URL.
    So `cargo test`, `rm -rf dist`,
    `ls > out.txt` and `git commit` run, while `cat .env`, `ls ..`, `rm ../*`, `ls > ../x`,
    `echo x >> ~/.bashrc`, `git show HEAD:.env` and `echo $HOME` ask. A rule still decides first.
    Undo does not make this safe on its own: it keeps the workspace's tracked and untracked files
    as they were, but not gitignored files, git refs, anything outside the workspace or anything
    beyond the filesystem (a database, a deploy, a remote). `rm -rf build` with `build/`
    ignored, or a script that writes elsewhere, runs unasked and cannot be undone, as in
    opencode; the git commands above are the ones that ask for that reason alone. (Before, only
    lines that only read ran.)
  - Each such ask carries `reason` (`tool::Reason`: `outside`, `unresolved`, `secret`,
    `searches`, `beyondUndo`, `moves`, `hidden`), and the card says it in a line under the title.
    The card shows the command once, in a box of limited height, and has no deny-with-reason field.
  - Auto-accept is the engine's (`Session::auto_accept`, set with `PATCH /sessions/{id}`, and
    `autoAcceptAll` in `/settings` for every session), so it works with no window open. It answers
    every ask, secrets, paths outside the workspace and lines that hide what they run included; only
    a deny rule still refuses, since it never asks. A subagent runs under its parent's. Turning it on
    answers every ask already waiting. The webview's old
    switches (`drift.autoAccept`, `drift.autoAccept.global` in localStorage) are handed to the
    engine on connect and removed only once the engine has taken them (a session the engine no
    longer has is let go; any other failure is offered again next connect); the webview no longer
    replies to asks itself.
  - A tool every call of which the rules deny is not offered at all, as opencode leaves it out of
    the request (`Tool::denied_outright`): the first rule for one of its kinds (`Tool::permissions`:
    `edit` for edit, write and apply_patch; `read` and `glob` or `grep` for the searches) that
    covers `*` denies, and nothing narrower before it allows or asks (`Compiled::denies_all`). A
    tool that declares no kinds (todowrite, question, task_output, task_stop, read_thread, the MCP
    resource tools) is judged under its own name, as its calls are, so `todowrite: deny` hides it. An
    MCP tool asks one fixed thing, so a rule denying `server/tool` removes it. An agent imported
    with `edit: deny` is no longer offered edit and write only to have them refused.
  - Rules for every workspace are kept in Settings > Permissions: an ordered list (kind, glob,
    allow/ask/deny) in the `permissionRules` setting, loaded into the engine's global policy at
    startup and replaced whole by `PUT /permission-rules` (`GET` reads it). They are checked after
    the rules in drift.json and the first match wins, so a project's deny and ask rules still decide
    first; a project's allow rules are checked last, after these, so a committed file never loosens
    a rule of the user's. A
    rule whose kind names no operation or whose pattern is no glob is refused with the reason, and
    the list holds at most 200. Below them, under "Always allowed in one workspace", a workspace
    picker (the active workspace first) shows that workspace's "always" grants, since a grant holds
    only where it was given: grouped as shell commands, files and folders, websites, MCP tools and
    other, each shown as what it covers, with a filter once there are eight or more, a trash icon on
    each and Revoke all, through the routes below. One answer that names the same grant twice
    (`a | head; b | head`) keeps it once, and twins an older build stored are dropped on load.
  - "Always" holds for the workspace, in every session and across restarts (`Permissions::bind`
    ties each planned session to its workspace; grants are kept in the `permissionGrants:<id>`
    setting), as opencode keeps it for the project. A session with no workspace keeps its grants
    in memory. Answering "always" also answers "once" for every other waiting ask that the new
    grant now covers, under the policy each was asked under. What it covers is opencode's reach:
    each command of a shell line widened to a known subcommand; for a fetch, the whole site
    (`https://host/*`); for a path outside the workspace, its whole folder (`Grant::Folder`, the
    folder itself for a search of one), unless the path may hold secrets or the folder is a drive
    root, the home folder or any folder holding it (`C:\Users` or `/home` would cover every
    user's home), or a folder in home where tools keep their sign-ins, or below it: hidden folders
    (`~/.ssh`, `~/.aws`), Windows' `AppData` (gcloud, GitHub CLI) and macOS's `Library`. Secret
    files, guarded workspace files and lines that hide what they
    run or redirect stay exact. Each request carries `always`, the grants that answer would make,
    and the card shows them on the button's tooltip. The card's button reads "Always
    allow in this workspace". `GET /workspaces/{id}/permission-grants` lists them (each tagged
    `grant`: `exact`, `subcommand` or `pattern`); `POST .../permission-grants/revoke` with one as
    listed takes it back (404 if it is not held), `DELETE .../permission-grants` takes back all,
    and the stored list is rewritten each time. All three answer 404 for a workspace the engine
    does not have, before anything is loaded for it. When the shell forgets a removed workspace
    (`store_forget_workspace`, only for a workspace marked removed), it first calls
    `Engine::forget_workspace`, which drops the workspace's stored and cached grants and its
    trusted project commands, then deletes its own row, so a failure in between can be retried;
    the shell never names those keys. That runs from the seven-day purge of removed workspaces,
    once `POST /workspaces/{id}/purge` has deleted their conversations.
    Searches also evaluate their `grep`/`glob` rules. An approved search covers the files under its
    path, outside the workspace and in the scratch directory too, unless an explicit rule says
    otherwise: a file a rule denies is skipped, and one a rule asks about is skipped unless the
    session already granted it, so approving a directory search cannot bypass file restrictions.
    The rules are compiled once per search (`permission::Compiled`), not per file.
  - File asks (read, edit, write, apply_patch) carry the absolute path and, inside the workspace,
    the relative one (`Ask::path`); rules and approvals match either, so a committed `src/**`
    or `src/generated/**` rule works on every machine.
  - A subagent inherits its parent's approvals (`Permissions::inherit`, registered when `task`
    creates it); it shares the workspace, so it has the workspace's grants as well.
  - Replies are `once`, `always`, `deny` and `stop`, with an optional `message`. `deny` refuses
    the call and the turn goes on; the model's result reads "The user denied permission for this
    call. They said: ..." when there is a message. `stop` refuses it and ends the turn that asked,
    as Stop does for that turn only: for a subagent's request that is the subagent (its parent sees
    it stopped and goes on), never the parent or other workers. A call a rule refuses says so
    ("A permission rule forbids this call."), never that the user did. The permission card offers
    Allow, Always, Deny and Deny and stop, with a note field whose text goes as `message` on
    either refusal.
  - A file tool's ask carries `diff`, the change it would make (`edit` worked out as the edit
    would, against the file as it is now; `write` from what the file holds or from nothing;
    `apply_patch` the patch itself), cut at 64 KB on a line. The card shows it, so the user
    approves the change, not just a path. The call holds the file locks while preparing the preview,
    waiting for approval and writing, so another session cannot add matches during that wait.
    External editors and shell commands do not participate in those locks.
    Rules and approvals never look at it. An edit that
    would not apply carries none; running it says why.
  - A shell line is split into the simple commands it runs (`tool::command`, bash and PowerShell
    quoting, escapes and operators) and each is judged on its own: any denied command denies the
    line, and it runs without asking only if every command is allowed. So `git *` does not cover
    `git status && rm -rf ~`.
  - A line that hides what it runs (command substitution, backticks, subshells, groups, script
    blocks, `eval`/`Invoke-Expression`, the `&` call operator, or a launcher such as `bash -c`,
    `sudo`, `env`, `xargs`) is judged whole, and a wildcard rule never allows it, not even `bash *`
    in drift.json or an "always" widened to a pattern: only an exact rule or approval of that line
    allows it, while any matching deny still denies it.
  - A redirection that writes a file (`>`, `>>`, `>|`, `n>`, `&>`, `&>>`, `>&file`, `<>`, and
    PowerShell's `*>`) makes the line exact-only too: `git status > victim.txt` is covered by
    neither `git *` nor an "always" for `git status`, and "always" on it records only that line.
    Stream duplications (`2>&1`, `>&2`, `n>&-`) and sinks (`/dev/null`, `/dev/stdout`,
    `/dev/stderr` in bash, `$null` in PowerShell) write nothing. Git Bash has no `nul` device, so
    `> nul` counts as a write; the tool description on Windows says the shell is Unix bash, to use
    `/dev/null` and not `NUL`, `cd` and not `cd /d`, and `C:/dir` or `/c/dir` paths. Quoted or escaped operators are text. Redirections are listed after
    the command's words (`Ask.writes` names the targets) so the program word stays first.
  - A secret read is held to the same bar: `read *` or an "always" widened to `**` never allows
    `.env`; a rule or approval naming that file does, and any matching deny still denies.
  - A `cd` (or `chdir`, `pushd`, PowerShell `Set-Location`/`sl`/`Push-Location`) whose target stays
    inside the workspace is dropped from the commands judged: moving around changes nothing, so
    `cd crates && cargo test` asks only about `cargo test`. The directory is followed along the
    chain. A move that leaves the workspace or cannot be read (`~`, `-`, a variable, a glob, a flag)
    still asks, and so does every move after it. Nothing grants directory changes: the ask's
    pattern is still the whole line.
  - `bash` takes `workdir`, a directory to run in. One outside the workspace asks as a leading `cd`
    there would: the move joins the commands judged, and the pattern names the directory, so an
    earlier approval of the commands alone never covers it. Moves in the line are followed from it,
    and files a reading line prints are found from it.
  - "Always" grants each command separately. Known subcommand tools (`git`, `cargo`, `npm run`,
    `docker compose`, `gh`, ...) widen to their subcommand with any arguments (`cargo test` covers
    `cargo test --release`, not `cargo publish`); anything else, and every non-shell target such as
    a path, is granted literally. Nothing widens to a bare program name. Subcommands that run or
    install arbitrary code (`run`, `exec`, `x`, `dlx`, `install`, `i`, `add`, `ci`, `get`, `update`,
    `upgrade`) never widen: `cargo run`, `uv run python`, `docker run`, `npm install` and
    `pip install` are approved exactly as written. `npm`/`pnpm`/`yarn run <script>` still widen,
    since the script is the project's own and is named.
  - Deny rules also see each command as it runs: leading `NAME=value` assignments dropped (bash)
    and PowerShell's built-in aliases spelt as their cmdlets (`rm` is `Remove-Item`, `iwr` is
    `Invoke-WebRequest`, `saps` is `Start-Process`). So `FOO=1 git push` meets a deny for
    `git push*`. Approvals, allow rules and the line the user sees keep the command as written, and
    an assignment or alias never hides a launcher (`X=1 bash -c ...` is still opaque).
- **Sign-in.** Anthropic offers Claude Pro/Max and Console (paste-the-code flows); OpenAI
  offers ChatGPT through the Codex flow, where the engine listens on `localhost:1455` and
  the callback route completes on its own.
  - Loopback callbacks (Codex, MCP sign-in) listen on the host running the engine. Signing in from
    a remote device sends the browser back to that device's own localhost, where nothing listens,
    so those sign-ins must be done on the host; the paste-the-code flows work from anywhere.
    A callback finishes the sign-in only with the `state` it began with and a code or an error;
    any other request is answered and the wait goes on, so a stray visit cannot end it. Connections
    are read side by side, at most 32 at once, each given 10 s to send its request, so an idle one
    never holds up the browser's. Text shown on the result page is HTML-escaped.

## Baselines

`bun run bench:engine [runs] --legacy <Drift 1.3 install folder>` starts both engines in turn on the
same stub OpenAI-compatible provider, which answers at once (so only engine time is measured), and
runs the same workloads on each: a first prompt, 50 more turns in one conversation, five turns that
call `read` on a workspace file, 200 sessions, and repeated listing and history reads. Drift 1.3's
engine is its bundled opencode with Drift's plugins, started as its shell started it, in throwaway
data and config folders. Medians of three runs on the development machine, 2026-10-05 (1.3.8
against 2.0.0); memory and processor time are the engine process's own, as Windows counts them.

| Measure | Drift 1.3 | Drift 2.0 | |
|---|---|---|---|
| Cold start, spawn to first event | 1052 ms | 73 ms | 14x |
| First prompt to provider request | 805 ms | 3.8 ms | 212x |
| Later prompt to provider request | 25.8 ms | 3.7 ms | 7x |
| Provider reply to UI event | 13 ms | 0.5 ms | 26x |
| Whole turn, prompt to idle | 40.2 ms | 4.8 ms | 8x |
| Tool call to the next provider request (`read`) | 40.2 ms | 2.2 ms | 18x |
| Load a history of about 115 messages | 10.6 ms | 0.5 ms | 21x |
| List 200 sessions | 4.8 ms | 0.7 ms | 7x |
| Create a session | 1.5 ms | 0.7 ms | 2x |
| Processor time while idle, per 10 s | 344 ms | 0 ms | |
| Memory after the workload | 689 MB | 33 MB | 21x |
| Peak memory | 1209 MB | 47 MB | 26x |
| System prompt per turn | 12,300 chars | 3,556 chars | 3.5x |
| Tool schemas per turn | 25,370 chars | 15,001 chars | 1.7x |
| Approximate tokens per turn (chars / 4) | 9,418 | 4,639 | 2x |
| App and engine on disk (voice models aside) | 165 MB | 35 MB | 4.7x |

The cold start median of a native-only run of five is 46 ms; from an existing data folder, as the
app starts every launch, the engine is ready in about 27 ms (a fresh one also creates the database).
The whole-app start was not measured head to head, since both apps share the data folder; the
engine's start is what 1.3 waited on.

## Testing

- `tests/conformance/`: bun tests that spawn the real `drift-engined` (build it first; the gates
  and CI do), point
  `DRIFT_ANTHROPIC_BASE_URL` at a fake that replays recorded SSE fixtures in small chunks,
  and drive the engine over HTTP and WS: tool turn with permission, truncated stream,
  denial, retry plus submission replay, abort, cursor replay and restart. `bun run
  test:conformance` runs them alone; `bun run test` includes them.
- Rust unit tests per module. Edit matcher, `apply_patch` parser, SigV4, PKCE, catalog
  filter, permission rules and WS replay each get their own suite.
- `tests/conformance/`: bun test suites driving the HTTP and WS API against
  `drift-engined` through a recording provider proxy (own crate). Fixtures are committed.
  Upstream's test files are mined for scenarios, never copied as code.
- Perf: the three M0 numbers run in CI and fail the build on regression past a threshold.

## Effect on the app

- `src/engine/` talks only to the native engine. `native/client.ts` wraps the generated
  types, `native/events.ts` runs the socket, `actions.ts` implements every action the UI
  calls. Actions the engine cannot serve yet (share) raise a "not available yet" notice and return the
  neutral value their callers expect; each comes back native in the milestone that owns it.
- `native/adapt.ts` maps native sessions, messages, parts, permissions, providers and events
  onto the legacy store shapes (`@opencode-ai/sdk` types) that `store.ts`, `events.ts` and
  the components were written against. That keeps the whole UI working on the new engine
  without touching a component. At M4 the store adopts the generated types, the adapter
  goes, and `@opencode-ai/sdk` leaves `package.json`.
- The three features that read OpenCode's database now read `drift.db`:
  - The removed-workspace purge: seven days after a workspace is removed, the UI's sweep calls
    `POST /workspaces/{id}/purge` (`Engine::purge_removed_workspace`), which deletes every
    conversation of the workspace in one write (archived ones and subagents too), their shell
    output and the workspace's undo history, and announces each deletion. It refuses with 409
    while the workspace is on the sidebar again (`in_use`) or one of its conversations runs
    (`busy`), so the sweep keeps the record and tries again; 404 means nothing is left. Only then
    does the shell forget the workspace (`store_forget_workspace`).
  - Transcript search (`session_search.rs`) reads `drift.db` on a read-only connection of its own,
    so a scan never holds the engine's writer: the 500 newest conversations (spawned threads
    included, subagents not) of workspaces on the sidebar, through the message and part indexes,
    matching only text and reasoning.
  - Settings > Storage (`storage.rs`) sizes the database (transcripts and images, sampled) and the
    engine's undo history and shell output folders, and counts conversations. The opencode screen's
    event-log rules have no native counterpart: the engine already drops unreferenced undo
    history, week-old shell output and unreferenced images every six hours (`Engine::clean_up`),
    so "Clean up now" runs that same housekeeping at once and reports what it freed. Compact runs
    `VACUUM` on its own connection, refused while any conversation runs, and folds the log back
    so the file shrinks. The screen's strings stay English for now, like the rest of it.
- Settings has no Jev tool routing: the native engine routes no tools, so the toggle and its
  status polling are gone. The shell's `tool_routing.rs` remains only for the frozen opencode
  plugin and goes at M4 with the rest of the shell engine glue.
- A finished reply's footer offers Fork from here: `POST /sessions/{id}/fork {atMessage}` copies
  the history through that reply into a new conversation. `/fork` and the sidebar's fork copy
  everything finished.
- Archive and restore go through the engine first: the sidebar button, `/archive` and the
  Archive dialog call `PATCH /sessions/{id} {archived}` (archiving stops the session's turn and
  workers and forgets its permissions), and only once that succeeds is the shell's archive record
  written or cleared. That record still hides the thread and is the seven-day purge tombstone. A
  refused archive leaves the thread in place with an error; a refused restore leaves it archived.
  The purge deletes with `DELETE /sessions/{id}?archived=true`, which removes the session only while
  it is still archived, in one statement, and is 409 `active` otherwise: a thread restored in the
  engine whose shell record outlived the restore is kept, and the record is dropped. Archive,
  restore and the purge also take turns in the UI, so a purge never runs mid-restore.
- Each model gets the base prompt written for its family (`Model::prompt`, decided in
  `llm::catalog` from the tool profile and models.dev's `family`, never the id): `codex` (exactly
  the models that edit with `apply_patch`: keep going to the end, a sentence before a group of
  calls, edit only with `apply_patch`), `claude` (do what was asked and no more, prefer editing to
  new files, no speculative handling, a todo list for long work), `gemini` (confirm before
  assuming, small verified steps, no narrated tool calls) and `default`, the one prompt every model
  had before. All are Drift's own text in `session/prompts/`. `shared.txt` follows each, whatever
  replaces the family's part: it tells the model not to revert changes it did not make in a dirty
  worktree, what `<system-reminder>` blocks are, and how to shape a final answer. The agent's
  prompt follows as before. The environment section
  gives the working directory, whether it is a git repository, platform, the date (local, as
  opencode gives it: `platform::clock`, so a US evening is not already tomorrow) and the model's
  catalog name, and the scratch directory (`tool::scratch_dir`: `Drift/scratch` in the system temp
  directory, made when the engine opens), where reading, writing, editing and patching ask
  nothing (secret files still do), so temporary files stay out of the workspace. The prompt names
  the conversation's own folder in it, `scratch/<root id>` (`tool::conversation_scratch`, the root
  of its prompt-cache tree), so one conversation's leftovers never shadow another's while its
  subagents, spawned threads and forks share it. `task`'s text
  asks the model to say whether a subagent should change code or only report, how to check its
  work, and not to redo work it has handed off. A prompt sent to a writing agent right after a
  read-only agent replied carries a reminder, in the request only, that the read-only limits no
  longer apply (`prompt::remind_agents`); it stays on that prompt in later requests, so the
  prefix is unchanged, and later prompts follow a reply by the new agent, so they get none. Each MCP server whose tools the turn offers adds its initialize `instructions`
  under "# Instructions from the <name> MCP server" (`prompt::Setting`). Settings > Prompts
  edits the base prompts in the engine (`GET /prompts`, `PUT` and `DELETE /prompts/{id}`, one
  setting `basePrompt:{id}` each): "All models" (`all`) replaces every family's text, and a
  family's own replacement wins over it (`prompt::base_for`). A replacement is never empty (reset
  instead) and holds at most 64 KB. The shared rules follow it; Settings does not show them. A
  conversation picks up a change when it next builds its system prompt, at its next turn. The
  shell's old `family:*` overrides, written for the opencode plugins, are not read.
- MCP env and header values are secrets. `/mcp` and `mcp.updated` carry a `ServerView` with the
  names only. A save sends a `ServerConfigInput` in which a `null` value keeps the one saved under
  that name (400 `secret` when nothing is saved under it), so the editor shows saved values as
  empty masked fields. Its eye fetches one, `GET /mcp/{name}/values/{key}` (404 for an unknown
  server or name), into the field. The remote gateway marks every request it forwards with the
  `api::Remote` extension, and that route answers those 403 `local_only`, so a paired device never
  reads a saved value. Adding uses `?create=true` and is 409 `taken` rather than
  replacing a server of that name. Renaming is `POST /mcp/{name}/rename {to}`: one store step
  under the lifecycle lock that keeps secrets, closes the old name's slot as a remove would (its
  tools are named after it), and is 409 `taken` if the new name exists. The config's hash (which
  includes secrets) stays inside the engine, where it tells a connection which definition it serves.
- A captured MCP tool runs on a reconnected server only if that server still defines the tool
  as the turn was given it: same name, input schema, and read-only and destructive hints (a
  missing hint counts as MCP's default). A reworded description or a new title does not matter.
  A server that came back with the tool redefined (say, no longer read-only) is refused for that
  call, and the next turn sees the new definition.
- MCP management has one authority, the engine. The manager and the registry installer read
  `state.mcpServers` (loaded on hydrate, kept current by `mcp.updated` and `mcp.removed`) and
  change servers only through `/mcp`: save (a rename is one `POST /mcp/{name}/rename`),
  enable or disable, connect or disconnect, sign in or out, remove. Each row offers, in order,
  delete, Sign in (while the server needs one) or Sign out (while it has one), edit, disconnect (or
  connect) and the enabled toggle; Sign in opens the page in the browser and the row connects by
  itself once the user is back, its status reading "sign-in required" until then. The editor offers
  exactly what the engine's config holds (a command, its arguments, environment and working
  directory, or a URL and headers, plus the transport and a call timeout). A remote server's
  "Sign-in app (optional)" section, collapsed unless one is set, takes the client id, secret
  (masked, kept when left empty) and scopes of a pre-registered app; the sign-in itself is not a
  field, because the server asks for it. Workspace `opencode.json` servers and the shell's
  `mcp_server` and `mcp_decision` tables are no longer read by the UI.
- The MCP registry tab (`src/ui/mcp/registry.tsx`) lists GitHub's MCP registry
  (`api.mcp.github.com/v0.1/servers`, the same API as the official one, curated and ordered by
  stars), read whole once per app run (cached 6 h, every page) and searched locally: each word
  must match the title, the name after its namespace, the publisher, a GitHub topic or the
  description, in that order of weight, stars breaking ties. A search of two letters or more also
  asks the official registry (`registry.modelcontextprotocol.io`, name search only, slow), whose
  matches GitHub lacks (by name or repository) join below under their own heading when they come.
  Entries the registry marks deleted, deprecated or not latest are left out; one package or remote
  Drift cannot read leaves the rest of the entry usable. Cards show the logo, publisher, stars,
  description and how it runs (Remote, npm, PyPI, Docker, Needs a key); All, Remote and Local
  filter them.
- Opening a card shows its install sheet (`registryOptions` in `src/mcp-registry.ts`): every way
  Drift can run it, remotes first, and for the chosen way only what the entry leaves open, as
  fields: a header or variable with no value, or a `{placeholder}` in a URL, header or argument
  (secret ones masked, described from the entry). The first way needing nothing typed is chosen.
  Remotes become `http` or `sse` by the entry's own transport, and a bare key typed into an
  Authorization header is sent as `Bearer <key>`. npm runs as `npx -y <pkg>@<version>`, PyPI as
  `uvx <pkg>==<version>`, both `@latest` or unpinned when the entry names no exact version (as
  READMEs do), which the sheet says; after `uvx --from <source>` the entry names its own command.
  OCI images run as `docker run -i --rm`, with every `-e NAME=value` moved into the server's
  environment and passed by name, so secrets live where the engine keeps them write-only, never in
  the arguments. A named argument with nothing after it is a flag. The server installs under its
  title as a tool-safe name (`github`), else its last name segment. Once saved it connects; if it
  answers that it needs a sign-in, the sign-in page opens at once and the Servers tab shows it.
- The composer's reasoning picker lists the model's catalog variants (`adaptModel` fills
  `variants` from them) and sends the chosen name as the prompt's `variant`, or null for the
  model's default. A model without variants shows no picker.
- Workspace ids are shared: the shell's `workspace` table is the engine's, so the UI's
  workspace list resolves session workspace ids to directories without a second lookup.
- `src-tauri/`: `engine.rs`, `engine_db.rs`, `tool_routing.rs` and `usage_limits.rs` go.
  `remote.rs` loses its proxy half. `mcp.rs` shrinks as approval state moves into the
  engine.

## Risks

1. Anthropic subscription OAuth is a reverse-engineered flow and can break without notice.
   It sits behind the `AuthMethod` trait so a break is one file.
2. Streaming tool-call parsing differs per provider (Anthropic input JSON deltas, OpenAI
   Responses items, Gemini function parts). Recorded fixtures must cover partial chunks.
3. Branch divergence. `main` keeps shipping on opencode. `src/ui` changes merge cleanly;
   `src/engine` and overlay changes do not. No new overlay work lands on `main` once this
   branch is open.
4. Scope creep in M2 and M3. The exit criteria above are the guard.
