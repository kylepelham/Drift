# Checklist

Current state of the engine rewrite on `v2.0`. The plan and every
decision behind it are in `docs/engine-rewrite.md`. Tick items here as they land;
change the plan there when a decision changes.

## M0: skeleton

- [x] Cargo workspace with `crates/drift-engine`, linked into `src-tauri`
- [x] axum on loopback inside the Tauri process, `/health`, `/openapi.json`
- [x] WS hub: `seq`, ring buffer, `cursor` replay, `resync`
- [x] SQLite store with versioned migrations in `drift.db`
- [x] Generated TypeScript client wired into `src/engine/`
- [x] Perf baselines recorded against the opencode engine

## M1: vertical slice

- [x] Anthropic adapter: API key, subscription OAuth, streaming, tool calls, thinking
- [x] Turn loop
- [x] `read`, `edit`, `write`, `bash`, `glob`, `grep`
- [x] Exact-match edit with closest-region miss reporting
- [x] Permissions end to end
- [x] Snapshot before writing tools
- [x] Persistence
- [x] One `drift.db` connection shared by engine and shell
- [x] Real turns against Anthropic through `drift-engined` (read, edit with ask, bash with ask)
- [x] Drift UI against the new API (adapter over the legacy store shapes; engine-side verified, shell run pending)
- [x] Failure paths: terminal validation, atomic admission, replay eligibility, single-flight refresh (also once on a refused sign-in, which otherwise says it expired), hydrate cursor safety, full listings
- [x] M1 sign-off corrections: resolved paths, refused unsafe writes, process-tree stop, replay eligibility, auth fence
- [x] Conformance suite with recorded Anthropic fixtures (`tests/conformance`)

## M2: breadth

- [x] OpenAI Responses, Codex OAuth, `apply_patch` profile
- [x] Responses over a reusable per-conversation WebSocket with incremental continuation; SSE where the endpoint has none
- [x] Account-specific Daybreak model entries and request selection for ChatGPT sign-ins; backend treatment unverified
- [x] A ChatGPT sign-in offers only the speed modes its account's Codex model list names (no Ultrafast where it is not served)
- [x] Several sign-ins per provider as ordered accounts; a turn moves to the next the moment one reaches its five-hour or weekly limit, chosen from usage read off every response (Anthropic's header names unverified live)
- [x] Accounts on different plans: the model list shows what any account offers (Daybreak and speed tiers from every ChatGPT account's list), a turn goes to an account that can serve its model, and a refusal saying the plan lacks the model moves it to the next account at once instead of retrying
- [x] A cyber safety refusal (or one naming no policy area) sends the request again from the next account and keeps the conversation off the refusing account; other policy areas stand; switch notices say why
- [x] A compaction summary refused the same way is asked of the next account, and the conversation follows it
- [x] Gemini (adapter only; not yet exercised against the live API)
- [x] OpenAI-compatible generic with xAI, Z.ai, OpenRouter and LM Studio presets
- [x] Ollama, local and Cloud, on its native `/api/chat` at each model's full window (`num_ctx`), held to `contextLimit`; discovery checks `/api/version` and reads thinking levels from `/api/show`
- [x] Settings > Providers lists local Ollama before it answers; its panel sets the address and context limit and shows its installed models
- [x] MCP through rmcp: stdio, HTTP, approval (reconnect and reload: M3)
- [x] `todowrite`, `question`, `webfetch`
- [x] `skill`
- [x] Read-only tool calls run concurrently
- [x] Questions (blocking; async variant is M3)
- [x] Formatter hooks
- [x] Config loading: `drift.json`, agents, commands, skills, instruction files

## M3: tree and lifecycle

- [x] Foreground `task` subagents (abort cascades, no nested delegation, sidebar only while active)
- [x] Spawned threads: `/spawn <instruction>` copies the finished conversation into a linked, independent thread and starts it on the instruction (no draft, no review); the model cannot spawn; `read_thread` for spawned threads
- [x] Typed worker execution-mode resolver: explicit override, agent default, foreground fallback; no chat-keyword switches
- [x] Background `task` launch receipts and bounded engine-owned jobs, independent progress from the main session
- [x] Durable terminal results and idempotent parent completion delivery at safe provider boundaries
- [x] Parent-idle survival, worker/session Stop and restart interruption handling without automatic effect replay
- [x] Attributed worker permission/question waits, parent-scoped task output/stop API and generated lifecycle events
- [x] Async-worker conformance: engine-level gates (concurrent progress, out-of-order results, bounded slots, Stop while idle, single-worker stop, attributed asks, restart) and HTTP/WS conformance against the fake provider (progress events, parent carries on, single delivery, cursor replay, idle Stop wakes nothing)
- [x] UI task views: engine store `tasks` from `GET /sessions/{id}/tasks` and `task.updated`; transcript task rows follow the worker, not the launch receipt; Background tasks dock with state, current tool, Stop and open
- [x] Crowded task dock: live and undelivered tasks first, delivered history collapsed, independently bounded scrolling
- [x] Reply throughput uses persisted monotonic generation timing, excluding tool and request waits; no fabricated rate for old replies
- Agent-loop review at b93cbc9 (`docs/research/agent-loop-review-b93cbc9.md`):
  - [x] Undo/redo keep a path whose change chain another edit broke
  - [x] `apply_patch`: read-before-write for every existing target and move destination, an ask per path, whole patch checked before any write, rollback on a failed write
  - [x] SSE decoding keeps characters split across reads whole
  - [x] A worker cut off at its output limit is `incomplete`, not `replied`
  - [x] Malformed data URLs refused at admission; full mentions count as reads; mention reads bounded; steering judged against the running model
  - [x] Error and token bodies read within size and time bounds
  - [x] A session reads its own spilled output without asking
  - [x] Runners and installers approved only exactly; deny rules see past assignments and PowerShell aliases
  - [x] Undo history owned by workspace id; moves keep it; pruning parses outside the database lock
  - [x] Route-configurable timeouts, local routes 600 s; Deny and stop scope stated; OpenAI `prompt_cache_key`; `require_git(false)` for the large-file walk; stale concurrency doc fixed
- Worker review at 06a5e0c (`docs/research/worker-review-06a5e0c.md`):
  - [x] Each worker has its own token, registered before planning or queueing; Stop reaches it queued, starting, planning and running; checked again after a slot is granted
  - [x] Stop and prompt admission share one fence; deliveries carry the launch-generation scope through every wait into it
  - [x] Durable per-owner Stop count and per-task launch generation; restart recovery suppresses results launched before a Stop
  - [x] One claim-and-acknowledge delivery path: `delivered` set only in the write that saves the prompt or call result; task_output and foreground included; foreground recovery writes into its own call
  - [x] Worker plan (prompt, tools, limits, workspace, model) fixed at admission; only credentials refreshed at start
  - [x] Task and child session created or reused in one transaction; replays return the mode's own result
  - [x] `apply_patch` writes through staged copies, restores the failing step too, names files it could not restore; only NotFound is absence
- Worker follow-ups:
  - [x] Owed deliveries retried on the parent's job end and on repairs (credentials, session model/agent, agent overrides), with the reason exposed; a trigger racing a held claim is kept by the attempt; no timer loop
  - [x] Results Stop suppresses are held, not delivered, and ride along with the next user prompt, once
  - [x] `task_output` is background-only; launching calls own foreground (and failed-launch) results through their save
  - [x] Staged writes: Windows `ReplaceFileW` keeps the ACL or fails; delete-sharing refusal leaves the file; hard links documented; only recorded engine-named staging files cleaned
  - [x] New comments one line each
  - [x] Startup recovery settles recorded replacement pairs: a stranded backup is moved back, a failed restore keeps both files and the record; pairs recorded in one statement, forgotten in one short transaction after file I/O
  - [x] `edit`, `write` and undo/redo go through the staged writer; `write` treats only NotFound as a new file
  - [x] Held results ride along with a later permitted delivery, in the same write
  - [x] Undo and redo are all or nothing: a failed write puts back the files already changed, so a retry reports nothing as kept
  - [x] A replacement is marked `swapped` once its swap succeeds, so a stale backup is removed, never restored over a deliberate deletion
- [x] Fork: bounded (`atMessage`) and active (stable history, in-flight turn left out)
- [x] Forks ignore stale unfinished work before the current turn; copied orphaned calls become interrupted errors without changing the source
- [x] Restart recovery saves an interrupted foreground task's result into its parent call before acknowledging it, including old acknowledged-but-running calls in finished messages
- [x] Move with busy guard (subagents move along, branches stay; retarget refuses while running)
- [x] Per-action models from Settings > Agents: title (small model default, generated in the background), compaction, subagent pins
- [x] Compaction with recovery: automatic (meter threshold, Settings off switch, stops after 3 failures), overflow compact-and-retry, `/compact`; summary plus a 2-turn tail of a quarter of the compaction point (2k to 15k), nothing deleted
- [x] Retry with model switch: `session.retry` drives the retry notice, `POST /sessions/{id}/retry` switches a waiting turn's model at once
- [x] Revert (undo/redo with files, across subagents; the next prompt commits it). Diff: per-call diffs in tool metadata; no session diff endpoint until something consumes one
- [x] Shell timeout: Settings value pushed to the engine, model `timeout` wins, badge metadata while running and on expiry
- Native agent loop gaps (before async workers, in order):
  - [x] Undo restores only attributable paths and keeps later edits
  - [x] Snapshots: per-workspace lock, 10MB limit, retention and prune
  - [x] Shell-aware approvals: per-command decisions, no widening to the program name
  - [x] Secret files ask to be read inside the workspace, grep withholds them, examples exempt; `.git` and binaries skipped by search
  - [x] Anthropic conversation cache breakpoints (API key, subscription, Anthropic-dialect gateways)
  - [x] OpenRouter Claude caching: OpenRouter is a catalog provider; Claude models get per-block `cache_control` (system and the last two user messages) and cache usage is read; verified with a recorded exchange against a local stand-in
  - [x] SSE error classification and bounded, cancellable, `retry-after`-aware backoff
  - Review of items 1 to 6:
    - [x] Byte-exact shadow snapshots (attributes overridden, existing repos migrated)
    - [x] Changes seen during a command are unattributed and never undone
    - [x] Oversized tracked files leave the shadow index; reported as unrecorded, not deleted
    - [x] Snapshot cost measured; no tree reuse without a reliable unchanged signal
    - [x] File-writing redirections need exact approval (bash and PowerShell)
    - [x] Permanent quota errors never retry; oversized `retry-after` cannot panic; failed jobs release the session; cap after jitter
    - [x] Bounded shell capture; inherited pipes and background descendants
    - [x] `.envrc`, `cd` chains, opaque-construct docs, periodic prune (OpenRouter caching checked, left open above)
  - [x] Shared HTTP client with connect, header and stream-idle timeouts; Stop cancels while waiting
  - [x] Thinking budget within the output limit; max-tokens endings surfaced; unexecuted calls settled
  - [x] Repeated-call intervention (the per-turn step limit was removed: it cut long agent runs short)
  - [x] Shared tool-output limits with full-output artifacts (read, list, MCP, shell)
  - [x] Engine-owned steering and queueing at safe boundaries
  - [x] File discovery and @ expansion, every read through `tool::read_ask`
  - [x] Attachments validated against model capabilities; no silent drops
  - [x] Explicit denial and stop feedback; parent-to-worker permission inheritance
- [x] Per-session runtime config snapshots: a turn's `Plan` holds its config and the tool objects it offered (MCP clients included) until it ends; call-time config reads use the snapshot
- [x] MCP reconnect and reload: watched connections reconnect with capped backoff under the server's generation, planning waits up to 2 s for connects under way, an approved save reconnects at once while running turns keep their client
- [x] MCP lifecycle coordination: one lock over row writes, generation bumps, connect starts and publishes; bounded `initialize` and `tools/list`; superseded or abandoned attempts cancelled with their process tree; backoff kept until a connection proves stable
- [x] MCP tools in running turns: per-server slot so captured tools follow a reconnect of the same definition, disable and remove end calls and refuse captured tools, read-only calls retried once after a lost connection, calls that may have changed something never replayed
- [x] Async questions: default async, answers saved as a `clarification` prompt through normal admission (joins, starts, or only saves after Stop), card closes after the save, idempotent resend, engine-only parts refused from clients; per-request decision lock, submission replay settled inside the admission write, store-backed resend check that survives a restart, `question.result` frames for socket replies
- [x] Reasoning level (missed at M1): picker variants from models.dev `reasoning_options` (as opencode), mapped per wire after checking current provider docs (Claude adaptive effort or budget, Gemini level or budget, OpenAI effort, OpenRouter object, `reasoning_effort` elsewhere); variant saved per session so engine-started turns keep it (worker deliveries, question answers, subagents, branch seeds, retry with a model switch)
- [x] Bedrock (SigV4 or Bedrock API key, env and profile credentials, event-stream replies, Claude only) and Vertex (service account or ADC token, Claude and Gemini publishers); xAI and Z.ai as compatible presets. Verified against local stand-ins, not live accounts

### UI completion audit (`docs/research/ui-completion-audit-bc2a8cd.md`)

- [x] Composer agent selection runs the session as that agent (prompt `agent`, validated, saved at admission); sessions and messages keep the agent they ran as
- [x] MCP manager, registry installs and approval prompts on the native `/mcp` authority only; editor limited to fields the engine runs
- [x] Agent Settings apply what they show: overrides carry prompt, model, steps and tools (applied natively), any other field refused; editor projects the native agent
- [x] Model-family prompt editor states it is not applied and is read-only (no native family prompts)
- [x] Native base-prompt override (global or per model family) so the Prompts editor can save again (`/prompts`; a family's own wins over All models; the shared rules always follow)
- [x] Permission rules editor in Settings: list, add, reorder and delete the global rules (kind, pattern, allow/ask/deny), and the workspace's "always" grants with a way to revoke them (`/permission-rules`, checked after drift.json)
- [x] Archive and restore (sidebar, `/archive`, Archive dialog) archive in the engine first, with its Stop, then update the shell record
- [x] Bounded fork reachable (Fork from here on a finished reply); a resent prompt keeps its submission id until the engine answers for sure
- [x] Jev tool routing removed from Settings (toggle, state module and status polling)
- [x] Review fixes: MCP secrets never leave the engine (names only, write-only values), rename and add refuse a taken name, the archive purge deletes only what the engine still has archived, a prompt for another agent or level gets its own turn
- [x] Review follow-ups: captured MCP tools refused on a redefined reconnect, approval tied to the reviewed hash, unnamed and cleared variants hash apart, the composer shows the session's saved agent and level, legacy agent overrides save again
- [x] Second review: a follow-up is judged against the running turn by effect (agent by name, level by the reasoning it resolves to on the running model)
- [x] Second review: a prompt for another agent or level is queued durably and answered at once (202, `session.queued`), starts when the turn's step ends or the engine restarts; later prompts join or replace it; Discard and Stop return it, and nothing starts after a Stop
- [x] Second review: the composer shows a waiting prompt (who it runs as, or why it could not start) with Discard, and puts any prompt the engine gives back into the draft
- [x] Second review: composer picks are unsent edits cleared by an accepted send; a prompt names agent and level only when they change the session's, never null for a level the model lacks; the model falls back to the session's before the global default
- [x] Second review: the MCP approval hash is keyed (HMAC-SHA256, key kept by the engine); approvals under the old unkeyed hash carry over
- [x] Second review: a reconnected MCP tool is judged by name, input schema and safety hints, not its wording
- [x] Third review: a queued start lands only if every row it read still waits, so a prompt handed back never runs
- [x] Third review: a model change sent mid-turn waits for a turn on that model like an agent or level change; the composer shows the waiting model
- [x] Third review: a turn hands over to what waits only after its first request, so a result or answer arriving meanwhile gets its reply
- [x] App test pass: a model, agent or level sent mid-turn is followed by the running turn from its next request, as in opencode; the durable queue, waiting row and Discard are removed
- [x] App test pass: MCP approval removed (engine gate, route, hash, toast, buttons); rows are delete, edit, disconnect, enabled
- [x] Independent audit at ac1ab72: undo point save failures put files back; oversize writes refused and failed change records put back or reported; undo ordered by when writes finished (its queue findings went with the queue)
- [x] MCP OAuth sign-in for streamable HTTP servers: needs/has sign-in on the status, browser sign-in through a loopback callback, tokens in the keychain, sign-out; renames carry it, URL changes and removes forget it
- [x] MCP 2026-07-28: probe then fall back to the handshake, era kept per server (re-probed on save or refusal), stateless HTTP holds nothing open, tool lists re-read past `ttlMs` at planning, `input_required` declined, era on each row
- [x] MCP registry rebuilt: GitHub's curated registry popular-first with logos, stars and local ranked search, official registry matches appended; install sheet per run option (remote http/sse, npx, uvx, docker) asking only what the entry leaves open, secrets kept out of arguments, sign-in opened on install
- [x] Checks once per step over everything it wrote, in parallel within one budget, unchanged output not resent, fixers announced; a project's own check and formatter commands, and formatter programs installed in it, run only once allowed (each command answered on its own; always kept per workspace as the list of allowed lines)
- [x] MCP sign-in: typed 401/403 detection, pre-registered apps (`oauth: { clientId, clientSecret, scopes }`), SSE servers, failed sign-ins reported; loopback-callback limit on remote devices documented
- [x] Undo history across overlapping workspaces merges chronologically by canonical physical path, with independent snapshot owners for the original and final endpoints; full undo/redo, moving the marker, pruning, failed-marker rollback and broken-chain preservation are covered by end-to-end tests.
- [x] Concurrency follow-ups: atomic canonical-path reservations cover overlapping trees and outside-workspace writes; undo acquires one deduplicated path set and can cancel while waiting; Windows checks join a job before execution and cleanup waits for every job member; fork-finalization errors run partial-copy cleanup without masking the original error; snapshot-only parts are restored unless an explicit-removal tombstone forbids it.
- [x] Review follow-ups: undo holds all affected locks through marker commit or rollback; stopped checks are killed and reaped before history cleanup; whole-workspace fixers exclude file writers; a fork with a missing selected message fails and deletes its partial copy; long-line reads keep bounded buffers and check Stop per chunk; approval previews and execution share file locks; streaming gaps reconcile through HTTP and fuller snapshot prefixes survive live revisions; new paragraph comments reduced to one line and `files_for` documentation restored.
- [x] Fourth pass review: patch diffs kept under `fileChanges` beside undo's `changes`, checked through a real turn; deny rules come before kept "always" grants, which can be listed and revoked per workspace and go when the workspace is forgotten; a bare name linking out of the workspace asks; `filePath` only for file tools
- [x] Gaps against opencode, fourth pass: native file tools reach the UI's rows, diffs, file actions and citations; edit, write and apply_patch answer in one line with the diff in metadata; Git Bash found beside git, per-user and Scoop installs, `DRIFT_SHELL`; reading shell lines inside the workspace and workspace edits run without asking (drift.json, `.drift`, VCS internals and secrets still ask); "always" holds for the workspace across sessions and restarts and answers the asks it covers; command arguments split like a shell with any `$N`, `` !`line` `` runs as a checked call, `@path` is a mention; drift.json `instructions` take globs, absolute paths and `~/`
- [x] Third review follow-ups: a wrap-up runs no call even when the server ignores `tool_choice: none`, ends `limit` (migration 32) and reports a subagent's write-up as incomplete; repeated call ids in older sessions go out unique; webfetch's redirect note says the approved site; Gemini sampling from 2.5 on; read suggestions need three characters; ChatGPT titles on `gpt-5.4-mini`
- [x] Third review pass: call ids unique per session (engine ids when missing or repeated, migration 31) and Anthropic-safe on the wire; broken-JSON calls replayed with their parse error, wrong-case tool names run; a ChatGPT sign-in sees only Codex models with Codex limits, one-shots run at the weakest level with thinking room; a long single turn keeps its newest steps and its prompt verbatim when compacted; base prompt covers dirty worktrees, `<system-reminder>` and final answers; opencode's default reasoning, verbosity, thinking and per-family sampling; webfetch as a browser with a Cloudflare retry, redirects only within the origin; Windows PowerShell 5.1 described as itself; the last allowed step (and a repeat loop) writes up instead of losing work; agent sampling fields ignored with a warning; read suggests near names; skill lists its files; Z.ai keeps thinking
- [x] Second review pass: mid-turn prompts cannot pick a broken agent; a prompt steered into a command's turn returns the turn to the session's agent and model; legacy plaintext credentials merge into an existing encrypted store; Settings agent rules resolve last-match like agent files; broken subagents are not offered to the model
- [x] Review of 1a24e3720: approved searches cover their files outside the workspace and in scratch unless a rule says otherwise, with rules compiled once per search; empty signed Gemini text replayed only to Gemini; one-shot requests forbid tool calls on every wire; a broken agent or override refuses only itself, flow-map permissions read in opencode's last-match order; command agent and model last one turn and subagents always delegate; `task` has no model parameter; the credential ACL covers only the file; opaque rescaled images go JPEG first
- [x] Native agent issues and parity gaps: explicit rules restrict default-allowed reads, searches, skills, tasks and read-only MCP; Gemini sends raw schemas and keeps call signatures on their own parts (migration 30); one-shot summaries need a clean end; steering and retries stay on the admitted config generation; the credential file fallback is encrypted and private; BOM and CRLF kept through every write; agents keep permissions and a default variant (sampling and provider options refused); commands keep agent, model and subtask, and skills run as commands through the permission check; oversized returned images are scaled under provider limits or dropped with a reason
- [x] Review against opencode: a resumed socket brings the UI back online; writers of one file take turns across sessions (`tool::lock`); skills from `~/.agents/skills`, `~/.claude/skills`, every parent to the repo root and `skillPaths`, at any depth; forks copy page by page in SQLite and stop where the running turn began; a mid-stream snapshot shows the open part, deltas carry offsets; PDFs go whole to models that read them; file approvals show the diff, the card has deny-and-stop and a note; the reply's leading reads start while it streams; `read` pages through files over 10 MB
- [x] Follow-ups, third pass: formatter fingerprint keeps 16 bytes, covers peers and the project's plugins, runs once per write off the runtime with a bounded cache; grep stops past 2000 matches; read-only trust for an MCP server is a settings switch tied to its definition (`readOnlyMcp` removed); removed or renamed servers free their tool names
- [x] Follow-ups, second pass: formatter approval hashes the package's code and dependencies; `readOnlyMcp` vouches by name and what the server runs; MCP tool names kept once given; grep lists the first 200 by file and line with the total, and Stop ends it; forks carry the reads their history shows; a mention counts as read only once admitted
- [x] Follow-ups: project formatter approval covers the package version; `readOnlyMcp` lets the user vouch for servers read-only agents may use; MCP names hashed only on a clash; interleaved thinking on Bedrock and Vertex; Codex `session-id` and residency headers; git guidance in `bash`; `bash` `workdir`; grep on several threads; tool arguments checked against their schema; the read record kept across restarts
- [x] Gaps against opencode: interleaved thinking for API-key Claude with a budget; plan mode reads with bash, delegates to explore and loads skills under a `read_only` guard, primary agents' prompts ride on their turns so a switch keeps the cache; whole-tree captures chained within a step; shell reads count in the read record
- [x] External review at 0a38564: Chat Completions tool messages before same-turn text, `reasoning_content` back within the tool loop, OpenRouter Claude breakpoints on tool turns; built-in formatters only where the project uses them, rustfmt on the edited file alone; MCP tool names in provider-safe characters; refusals visible and context-window stops compacted; unrun calls closed after Stop; compaction under `limit.input`; glob newest of the whole walk; webfetch capped while streaming
- [x] Post-edit checks: `drift.json` `checks` run after edit, write and apply_patch (per file with `$FILE`, else once), problems added to the result, Stop kills them with their process tree

#### Retained features still on the OpenCode database (pending native UI work)

- [x] Removed-workspace purge: `POST /workspaces/{id}/purge` deletes a removed workspace's conversations, shell output and undo history (409 while it is back on the sidebar or one runs); then the shell forgets it, grants and trusted commands included
- [x] Transcript search reads `drift.db` on its own read-only connection (workspaces on the sidebar, spawned threads included)
- [x] Settings > Storage sizes `drift.db` and the engine's folders; "Clean up now" runs the engine's housekeeping; compact is refused while a conversation runs; the event-log rules, analyze and the daily cleanup timer are gone (the engine cleans every six hours)

## M4: cutover

- [x] Every legacy capability in `docs/research/opencode-exit-inventory.md` checked off or explicitly dropped (audit at 016f239cc; the gaps it found follow)
- [x] A stored part that does not parse loads as a raw unknown part instead of failing the conversation's read, kept byte for byte for export (imported history, newer builds)
- [x] Commands carry a skill's `argument-hint` and its subcommands, so the slash menu offers presets again (`config::arguments`; a wrapper that calls one skill inherits them)
- [x] Tests for two carried bounds (and the shell throttle no longer bursts after missed ticks): a socket that lags catches up from the ring or resyncs; a noisy shell command shows progress at most every `SHOW_EVERY`
- [x] `drift-migrate` conversations: shared and channel databases read in one read transaction each, at startup and after a workspace is added; each conversation whole or not at all through the one writer, once (`imported_session`), in its workspace or its repository's; ids re-minted in order; unmapped parts kept raw in an `opencode` envelope; step bookkeeping and unread display copies dropped; archived ones get a week from the import
- [x] Import bounded: read and written in pages (hidden until complete, an interrupted one redone), oversized parts streamed, checkpoints off the shared connection (62 s, 91 MB peak, reads held at most 123 ms on a 19 GB source)
- [x] Imported edits from a conversation's newest 30 messages and the past week get undo records rebuilt from opencode's diffs against today's files; Claude thinking keeps its signature; undo names files it has no record for (`unrecorded`)
- [x] `drift-migrate` settings, once each (`opencodeImported`): `auth.json` keys for providers Drift has and Anthropic/OpenAI/xAI sign-ins into the credential store, never over Drift's own; MCP servers from `opencode.json` and the shell's `mcp_server` table into `mcp_config`, on only when enabled and approved before, `{env:}`/`{file:}` read; global `model`, `instructions`, `permission` into `~/.config/drift/drift.json` when there is none; the rest (tools, plugins, other keys, unrenewable sign-ins) in the report (`opencodeImportReport`)
- [x] Import shown while it runs (sidebar progress); an interrupted conversation is finished by the next run; opencode's `AGENTS.md`, agents, commands and skills copied to `~/.config/drift` (home agents and commands now read from there directly); a workspace's conversation list loads once per connection, not on every switch
- [x] Before cutover: pending V2 `session_input` work checked (only test fixtures here); the import names any conversation holding queued prompts instead of running them
- [x] Import summary shown once in a dialog after a run that brought anything in or left anything out (`opencode_import_summary` hands it out once), left-out items grouped and worded in every locale
- [x] Usage limits read Drift's own credential (`Engine::current_credential`), renewing an expired sign-in through the engine's refresh lock
- [x] Usage limits list every account of a provider (`Engine::account_credentials`, fetched in parallel); the composer popover shows the first account with usage left
- [x] xAI SuperGrok sign-in (device code, renewed like the others); opencode's xAI sign-in imported
- [x] Model modes back in the catalog (fast, ultrafast, flex, pro from models.dev `experimental.modes`, as opencode listed them): own entries and prices, the base model on the wire with the mode's body fields and headers
- [x] A mode and its base take each other's signed reasoning; switching model or account omits incompatible reasoning without promoting it to ordinary assistant text
- [x] A `bash` `workdir` outside the workspace asks as `cd` there would, instead of refusing the call
- [x] A cyber fallback sets only that chat to the verified account (as `/account` does), so other chats keep the order and the chat stays there across restarts
- [x] A cyber refusal switches only to an Anthropic account the user marked Cyber Verified with usage left (read from `/api/oauth/usage` when unknown), and the conversation stays on verified accounts; Codex refusals stand for the user to pick a Daybreak model
- [x] A subagent refused or blocked by a safety classifier (`cyber_policy`, content filters) tells its parent only that it stopped early and to rephrase the request, with no filter named and no partial text, so the refusal does not cascade; calls a refused reply never ran say the same
- [x] A chat can be set to one provider account with `/account`; it uses it while it has usage left, then the order, and returns once it frees; subagents and spawned threads inherit it
- [x] Inline code paths: a double click selects the whole span, and copying it copies the full path, found from the files the chat touched in a drive-root workspace
- [x] A workspace command typed in a chat that has sent nothing runs on the composer's model instead of failing with no model selected
- [x] MCP rows: one on/off switch, connect button always in place (greyed out while off); read-only trust moved into the edit sheet, on for a new server, kept across saves
- [x] LSP diagnostics after edits (`lsp` module; a project's drift.json may only turn a server off) (replaces what upstream's `edit`, `write` and `apply_patch` reported; the plan's "Dropped" and "Post-edit" rows already say so):
  - Language servers from a built-in table of about thirty (opencode's, without its downloads), used only when installed on PATH or in a project's `node_modules/.bin`; `drift.json` can add, replace or disable one, as with formatters
  - Rooted at the nearest project marker (Cargo workspace, lockfile, `go.mod`, `*.csproj`, ...), one per root; started when a matching file is first read, so ready by the first edit; adopted into a process tree, shut down when idle or the engine stops
  - After a writing call (and after formatters), report the touched files' errors within a short wait, bounded in count and size, appended to the call's result and kept in its metadata
  - A server that is missing, crashes or answers late never fails or delays the call beyond the wait; the result just carries no diagnostics
  - No model-facing `lsp` tool for now; revisit once diagnostics prove useful
- [x] Model-family base prompts chosen from the catalog entry (Codex/GPT, Claude, Gemini, default), Drift's own text; the shared worktree, `<system-reminder>` and final-answer rules in each (`shared.txt`, kept under any replacement)
- [x] Delete the shell MCP runtime and Jev routing (with the legacy sidecar manager, the config watcher and `engine_db`; agent overrides now `prompts.rs`, the old approval fingerprint lives in the import, the orchestrator agent is a native built-in) (`mcp.rs`, `mcp_external.rs`, `tool_routing.rs`, their commands, remote gateway entries and watcher hook); the UI no longer calls any of them
- [x] i18n sweep: drop keys the native UI no longer uses from every locale (ten more after the cutover: fork, startup, usage, MCP status and move keys; keys built at runtime kept; earlier: `drift.mcp.description`, `drift.mcp.authenticate`, `drift.settings.prompts.astraDescription`)
- [x] `DRIFT_*` env vars and `drift` data paths (the engine reads only `DRIFT_*` of its own; config in `~/.config/drift`, the app's data in its app data folder, `drift-engined` defaults to `~/.local/share/drift`; opencode names remain only where Drift reads opencode's data or speaks its protocols: the importer, the companion discovery probe, the ChatGPT sign-in originator)
- [x] Delete `engine/*`, `@opencode-ai/sdk`, overlays, `build-engine.ts`, `build-extensions.ts` (with the sidecar binary, the opencode update workflow and its CI steps; sounds moved to `src/assets/audio`, opencode's license to `licenses/`; `bun run dev` runs the native engine only)
- [x] Remote gateway collapses into the engine router (in process; the event socket closes when its device is signed out)
- [x] Docs rewritten for the new engine (README, `docs/engine.md`, architecture, MCP, extensibility, store, remote, CONTRIBUTING; research and comparison docs kept as history)
- [x] Review after cutover:
  - [x] Imported opencode permission rules kept in written order and the whole list reversed (opencode's last match wins, drift.json's first); `"*"` and a single top-level decision come in as kind `*`, anything else is reported; a broken `opencode.json` falls back to `opencode.jsonc`
  - [x] Orchestrator driven by the engine (`session/drive.rs`, `nudge` parts, 30 per user prompt counted from the transcript); the app only shows how a turn ended
  - [x] Compaction tail a quarter of the model's compaction point, 2k to 15k (a 32k local model no longer compacts every step; large windows keep the 15k they had)
  - [x] Summary on the conversation's own model with a warm cache is the turn's next request plus the instructions (`step_request`), read at the cached price; otherwise lean (files by mention, tool results cut to 2,000 characters); one-shots retry provider faults with a turn's backoff, a compaction's shown as `session.retry`
  - [x] The system prompt's date is the local one (`platform::clock`)
  - [x] Tool descriptions match the tools (edit/write one-line result, webfetch's 64 KB bound and saved file, read's image limits, task's missing delegation tools), pinned by a test; webfetch's own 100k cut dropped so the saved file holds the whole page
- [x] Parity gaps after cutover:
  - [x] `glob` and `grep`'s `include` read patterns as ripgrep's `--glob` (`*.ts` at any depth), one matcher; a Stop ends the glob walk
  - [x] Language servers: opencode's list where installed (PATH or `node_modules/.bin`), rooted at the nearest project marker, warmed by a read, pull diagnostics
  - [x] Agents with `mode: all` or no mode are both primary and delegated to; `hidden`, `disable` and `defaultAgent` read; opencode's `default_agent` imported
  - [x] Files of offered skills read without asking (secrets excepted)
  - [x] The system prompt lists only skills and subagents the agent may use
  - [x] Long-prompt pricing from models.dev's context tiers
  - [x] `read` errors on an offset past the end and says when a file is empty
  - [x] One language server per root however many reads ask at once; a failed start's cooldown is per root
  - [x] `disable` never removes the engine's action agents; with `build` disabled new sessions take the first conversational agent
  - [x] Compaction summaries charged like replies (failed attempts included); the UI's cost total sums message costs
- [x] Where native was worse than opencode:
  - [x] Permission defaults as opencode's: tools run unasked except paths outside the workspace, secret files, recursive searchers, guarded files and explicit rules
  - [x] A tool a rule denies outright is not offered (MCP tools matched exactly)
  - [x] "Always" widens to the site of a fetch and the folder of an outside path (never a drive root or home); the button says what it covers
  - [x] Auto-accept kept by the engine, per session and globally, never covering secrets or outside paths
  - [x] `edit` on a missing file says to use `write`; `/share`, `/unshare` and the Shared badge removed
  - [x] MCP image and PDF resources embedded in a call's result reach the model as files
  - [x] Stdio MCP servers run per workspace, in its folder and with it as their root; a user's disconnect holds until they connect again
- [x] Review of that round:
  - [x] A shell redirection is judged by the file it names (`>~/.bashrc`, `>../x`, `>/etc/x`, `C:x`), so writing outside the workspace asks again
  - [x] Stdio MCP servers never run shared or serve another workspace; a removed workspace's stop, and any left unused 10 minutes
  - [x] The webview's old auto-accept is forgotten only once the engine has taken it
  - [x] A shell ask says why it asks, and that auto-accept leaves it to the user
  - [x] "Always" never widens to a folder holding home or inside a hidden folder in home
  - [x] Tools that declare no permission kinds are hidden by a rule denying their own name
  - [x] `git clean`, `git reset --hard` and `git push` ask; the docs say plainly what undo does not keep
  - [x] 809 opencode leftovers dropped from every locale, with a test against new ones
  - [x] A shell line's program and git subcommand are read past `NAME=value` prefixes and aliases (`FOO=1 git push` asks)
  - [x] A lean compaction request keeps the workspace's MCP tools defined
  - [x] A workspace's stdio MCP servers run while any window or device has it open (`workspace.open` on the socket); unopened, they stop 5 minutes after their last use
  - [x] "Always" never widens over `AppData` or `Library`
  - [x] Auto-accept answers every ask (secrets, outside paths and hidden lines included; a deny rule still refuses) and clears asks already waiting; the card shows a command once in a bounded box, with no deny-with-reason field
- [x] Head-to-head with Drift 1.3 (`bench:engine --legacy`): faster on every measure, from 8x per turn to 212x for a first prompt, with a twentieth of the memory and no idle processor use
- [x] Remote access loads history again (the gateway mounts the engine with `nest_service`); the sidebar reorders on a finished reply; the OpenCode credits are gone
- [ ] User testing of the native engine before release
- [x] Perf numbers versus M0 baseline (Baselines in `docs/engine-rewrite.md`; `bench:engine` now runs a native turn): cold start 32 ms vs 1012, prompt to provider 4 ms vs 1066, about 4.6k tokens per turn vs 9.4k

## M5: hook seam

- [x] `Hook` trait with serde types (`hook/mod.rs`): tool before/after and session events, dispatch in listed order
- [x] WebAssembly plugins: wasmtime behind the default `wasm-plugins` feature, WIT contract in `crates/drift-engine/wit`, WASI sandbox with nothing opened, five-second calls, compiled code cached under the data dir, `plugins` in the user's own drift.json only, `GET /plugins` and `POST /plugins/reload`, example `plugins/guard` built and run by the tests
- [x] Settings > Plugins lists loaded plugins with their errors, a switch for each and a Reload button
- [x] Plugin events: prompt submit (refuse, rewrite, add context) and turn end (continue with a prompt, three at most); host interfaces `store`, `files`, `process`, `http` and per-plugin config, each shown as a capability in Settings
- [x] Plugin events: permission (answers only an ask the rules leave to the user), compaction (instructions for the summary, then a `compacted` session event); `notify` host interface shown as a toast
- [x] Secret masking: the `masking` world's `replacements()` export (optional; older plugins load as before), applied by the engine to every request (`llm::mask`) and reversed in every tool call the model makes; `plugins/secrets` names the pairs from its config
- [x] Declared plugin settings: the `configurable` world's `settings()` (text, number, toggle, choice, items, pairs), defaults filled into `host.config()`, values checked on save, a form in Settings with `+ Add` rows for lists and pairs; `secrets` and `searxng` declare theirs
- [x] Plugin registry: nine plugins at github.com/kylepelham/Drift-Plugins (guard, protect-files, auto-format, lint-check, test-gate, notify, git-autocommit, git-context, tool-log), Settings > Plugins > Registry with cards and an install sheet in the MCP registry's style, install with a hash check, remove, config; custom registry sources for plugins and MCP servers (`registrySources` setting) so a team publishes its own at one URL; a source is a URL, a GitHub or Azure DevOps repository (private with a token in the credential store) or a folder on a share, may allow http or trust an internal CA, and is read by the engine so the webview never holds a token
- [x] Slang language plugin in the registry (Khronos' grammar, `slangd`) and a Languages category; plugin grammars reach the syntax worker as plain copies, so they highlight in the app and not only in tests
- [x] Settings > Skills: every skill the engine offers (workspace, user, packs) with a switch each (the engine's `disabledSkills` list; the files are never renamed); a registry of single skills and packs (Superpowers, Matt Pocock, Addy Osmani, Karpathy, Erik Darling) with the skills to take chosen before install, unpacked from a pinned archive under `~/.config/drift/skills`
- [x] Bundles in Settings > Plugins: a Claude Code plugin folder (skills, commands, agents, `.mcp.json` servers, `bin/` programs) installed from an archive pinned to a commit under `~/.config/drift/bundles/<id>`, one switch for the bundle and one per part (`bundles` setting), its MCP servers saved as rows the bundle owns and hidden from the MCP list, `bin/` on the shell's PATH after the user's own, `${CLAUDE_PLUGIN_ROOT}` filled in, hooks listed and never run; Universal Modder is the first in the registry
- [ ] Background task controls: move a running foreground task to the background; add a follow-up to a running background task
- [x] A background task waiting for a slot says so: the transcript row shows "queued" rather than running with a ticking timer (`delegatedRecordStatus` and `taskTiming` treat queued as active), a resumed task does not show the earlier run's tool count and time, and the sidebar and child view show the queued invocation instead of the finished earlier run
- [ ] Measure `edit` miss rates per model family before considering any fuzzy fallback
- [ ] Charge titles somewhere visible (they have no message of their own)
- [ ] MCP resource templates as a tool (`mcp/resources.rs` lists and reads resources only)
- [ ] MCP resources attachable from the composer, as opencode's `@` picker offers them
- [ ] Translate the 349 English keys each locale lacks (they show in English meanwhile)
- [ ] A plan file the plan agent may write (opencode allows `.opencode/plans/*.md`), so a plan survives compaction
- [ ] Only if the UI or headless use wants them: user-run `!command` turns, `@agent` mention parts, `format: json_schema` structured output, project references

## 2.1.1: agent correctness

Decided after the 2.0.2 research pass; the plan is "After 2.0.2" in `docs/engine-rewrite.md`.

- [ ] `write` refuses a file that changed since the agent's last full read (hash of the read, checked under the file lock; partial reads are not a full view; Drift's own writes and formatters record the new hash), with tests for an outside edit at a newer, equal and older mtime
- [ ] Honour skill `disable-model-invocation` (hidden from the model) and `user-invocable: false` (hidden from the slash menu)
- [ ] Every check result reaches the model as one line (passed, failed, unavailable, denied, timed out, stale), a failure links its full log, and a later edit marks an earlier pass stale
- [ ] One nudge when a turn ends with a configured check still failing; Stop still ends it, and failures from before the turn do not count

## 2.1.2: what compaction keeps

- [ ] After the summary, carry the background tasks still running or owed, the todo list and the skills invoked at their current version

## After the opencode v2 review

Decided on 2026-10-19; the plan is "After the opencode v2 review" in `docs/engine-rewrite.md`, the
evidence `docs/research/opencode-v2-comparison.md`. Work in this order.

- Quick fixes:
  - [x] `~` in tool paths expands to home before resolving, for every path-taking tool
  - [x] Stream idle limit 900 s by default on every route
  - [x] Tool input repaired where its schema allows one reading, before validation (built-in and MCP)
  - [x] Gemini `MALFORMED_*` finishes retried; wire-fix sweep done, each fix tested or recorded as not affecting Drift
  - [x] Cache key is the session tree's root (workers, forks, spawned threads); WebSocket continuations stay per session
  - [x] `edit` checked against v2's cases: folding and trailing-whitespace tiers after exact, per-region line endings
  - [x] `todowrite` answers in one line instead of echoing the list; description asks for items done as they finish
- Cache stability:
  - [x] Cache-prefix diagnostics log the first changed segment when cache reads drop
  - [x] Instruction baseline: frozen system prompt, `instruction_update` parts for changed sources, re-baseline on family switch, compaction and undo, forks share their source's prefix
  - [x] Reasoning level changes sent as per-message effort on models with the catalog capability
  - [x] Newer Claude features confirmed in Anthropic's docs and adopted: mid-conversation system messages, thinking `block_binding`, `between_tools`
  - [x] Settings > Execution > Prompt cache: warming (interval, window, prompt) and Anthropic one-hour cache where the route accepts it, all off by default
- Turn robustness:
  - [x] A length stop continues the turn with a note, at most twice in a row; cut-off calls carry an input excerpt
  - [x] Interrupted top-level turns resume after a restart (switch, on by default, two resumes per prompt)
- [x] Importer reads opencode v2 conversations, sign-ins and config shapes
- Features:
  - [x] `websearch` with Firecrawl, Exa and Tavily over one provider trait, key lists rotated on 401, 402 and 429, `auto` routing, plugin providers through a `searching` WIT world
  - [x] Pages through the same providers and keys: `websearch` page content, the developer index and a site's pages (`site`, with `content` a bounded crawl); `webfetch` reads a blocked or JavaScript-built page through a provider, never a private URL
  - [x] MCP elicitation answered through a blocking question card
  - [x] References: named outside paths and git repositories, listed in the baseline, read unasked, project references approved first
  - [x] Worktrees (the M6 item) with `worktree_create`, `worktree_list`, `worktree_remove`, `session_move` and `worktree.setup`
  - [x] Plan agent writes only under `<data>/plans/<workspace id>/`, discusses first, plan paths survive compaction
  - [x] Prompt delivery `queue` beside the default `steer`: Alt+Enter, edit, discard, send now
  - [x] `drift-engined --acp` serves the Agent Client Protocol on stdio
- Voice and media:
  - [x] Cloud transcription for dictation (OpenAI, Groq, Deepgram, ElevenLabs Scribe, AssemblyAI) beside local whisper
  - [x] Read aloud: play button per reply and an auto-read switch, OpenAI and ElevenLabs plus one local voice
   - [x] ElevenLabs voices listed from the account (own, saved from the library, workspace, premade) instead of a pasted ID
  - [x] `generate_image` tool (OpenAI, Google, xAI), off until enabled, asking by default
- Design first, proposal for Kyle, no code:
  - [x] Voice mode: realtime model or transcription, turn and read-aloud pipeline
  - [x] Code Mode: measurements and the four paths compared
  - [x] Compaction by the provider (OpenAI `/responses/compact`, Anthropic `compact_20260112`)
  - [x] Models choosing a worker's model, against Settings pins and accounts

## M6: capabilities

- [ ] One settings mechanism decides the tools, instruction sections and settings a session is offered; new capabilities off by default, and a session with them off is unchanged
- [x] Background processes, on by default:
  - [x] `bash` `background: true` returns a process id; a command at its time limit moves to the background instead of being killed
  - [x] `process` tool: list, output (new lines or search), input (asks like `bash`), interrupt (stops instead on Windows), stop, wait for a line or exit; background processes get an input pipe
  - [x] A process outlives the turn and Stop; the dock's Stop, archiving the conversation and quitting Drift end it; a subagent's end with its run
  - [x] Processes in the Background tasks dock with a live last line, an Open link for a printed URL, and Stop
  - [x] A URL a process prints is handed back, so a dev server plus the chrome-devtools MCP is the browser check
  - [x] Settings > Execution switches background processes (the `process` tool and bash `background`) and the hand-off at the time limit; off restores stopping at the limit
  - [x] A process that exits after the turn wakes its conversation with its exit code and the end of its output, unless the model saw it end, it was stopped, or the user pressed Stop since it started
- [x] Browser (`docs/browser.md`): one engine-owned browser per conversation, streamed into a browser pane
  - [x] Chrome and Edge over the DevTools Protocol in a job object; isolated profiles by default, shared per workspace in Settings; capped caches and cleanup
  - [x] `browser` tool: open, navigate, snapshot with refs, click, fill, type, press, scroll, wait, screenshot, eval, logs, dialog, viewport, pages, batch, stop; host asks with loopback and private hosts allowed
  - [x] Pane: screencast over `/sessions/{id}/browser/view`, page tabs, address bar, input, auto-open, collapse keeps testing, Stop ends it; idle browsers end after 30 minutes
  - [x] Pane: opened by hand from the header's globe button, page laid out to fill it (Chrome and Edge), the page's cursor shown over the picture; a click that opens a dialog reports it instead of timing out
  - [x] Screenshots capped at 1280x800's worth of pixels in the page's shape, clicks scaled back; `zoom` enlarges a region of one
  - [x] Project browser config in `drift.json` (engine, base address, engine by address, profile, window, integrated sign-in, `login`, notes), keychain credentials the model never sees, passwords hidden from every result
  - [x] IE mode through IEDriverServer (downloaded when missing): frames walked by one snapshot, VBScript `eval`, popups as tabs; web-test's per-app helpers replaced by project notes
  - [x] IE mode with a machine's Enterprise Mode site list: one Edge without a debugging port, so the list routes pages to IE mode or Chromium and shares its cookies; Chromium tabs through Drift's `chrome.debugger` relay extension, IE mode tabs through IEDriverServer attached to the same Edge; one pane and tab list for both
  - [x] Firefox and Camoufox over WebDriver BiDi (Camoufox needed only its BiDi preference, so no Playwright driver); Camoufox downloaded from Settings
  - [x] Settings > Browser tab: defaults, each engine's status, path and download, the workspace's drift.json section and stored sign-ins
  - [x] Performance: `trace` (reload, or start and stop around an interaction; optional throttling) saves the trace and summarises load timings, layout shift, long tasks, network and interactions; `audit` runs Lighthouse (installed with npm on first use) for accessibility, best practices and SEO
- [ ] Worktrees: per-thread toggle at start; branch `drift/<name>` from the current commit under Drift's data; uncommitted changes not copied (said so); spawned threads inherit; never merged by Drift; purged with the thread when merged, asked otherwise
- [ ] `/watch-pr`: poll through `gh` about once a minute, wake the thread on CI failure or a review comment, stop at merge, close or the fifth wake

### Later, each needs its own design round

- [ ] Computer use: see and drive app windows (`docs/research/drift-versatility-2.0.2.md`)
- [ ] Audio and video as evidence the model can use (same report)
- [ ] Remote execution targets (same report)
- [ ] Deferred MCP tool schemas, only if a workspace still sends more than about 30 KB of them (`docs/research/claude-agent-quality-2.0.2.md`)
- [ ] Pin the user's own corrections through compaction, once there is a rule for when a new goal retires them (same report)

## Conversation sync (`docs/sync.md`)

- [x] Cryptography: password stretched with Argon2id into a login key and a wrapping key, group key wrapped for the server, per-object keys, signed objects bound to computer and sequence, vouched device list, blinded attachment names
- [ ] Server: Worker, R2 and a Durable Object on the user's own Cloudflare account, with a setup wizard and an in-process fake for tests
- [ ] Upload each computer's chats and catalog; open another computer's chats in a temporary view
- [ ] Continue another computer's chat as a fork in a mapped workspace
- [ ] Computers button in the sidebar, Settings > Sync (password, authenticator, remember, per-workspace opt-out, storage), phone picker

## Drift for Android (`docs/android.md`)

- [x] Desktop side: one-time pairing tickets and QR, remote API version and computer name, all reachable addresses, the LAN MAC, and the tunnel with its key
- [x] Android shell: `src-android/` crate, pinned-TLS proxy, PC list, QR linking
- [x] Reach from anywhere: OpenTunnel on the PC (loopback PROXY v2 listener, exact host check), tunnel key pinned by the app, network and tunnel raced, addresses refreshed from `/auth/me`; typed codes, discovery and the browser QR removed, browser access behind its own switch
- [ ] Native polish: back gesture, safe areas, keyboard, biometric lock, offline banner
- [x] The desktop drives another computer too: the phone's proxy shared as `crates/drift-remote-client`, a computer menu in the sidebar that switches the main window, window controls only for the other computer's page
- [x] Linking simplified in every direction: the device finds computers nearby (UDP `41718`) or takes an address, asks, and the computer's user accepts or declines after comparing a six-digit code both screens show; requests only from its own networks; the QR code, pairing link, one-time ticket and Android code scanner are gone
- [x] Quick computer switching: optional one-click tabs under the sidebar's top row with offline computers dimmed, Ctrl+Alt+1 to 9 by place in the menu, and rebindable next and previous computer shortcuts
- [x] Small-screen UI: labeled settings navigation, touch-sized controls, picker sheets, multiline composer, bounded approvals, fitting search/previews, scrollable pairing, and Back dismissal
- [x] The composer is pinned (`position: sticky`) inside the transcript's scroller, so the browser scrolls the conversation from over it natively; no forwarded wheel; frosted under a background picture
- [x] Settings and folded workspaces survive relaunch (the app keeps the page's storage across the proxy's changing port), microphone permission for dictation, word-boundary wrapping in settings, gutter comments in the review panel
- [ ] Phone extras: dictation, share target, camera and gallery, cues, Wake-on-LAN
- [ ] Background notification service, CI signing, release APKs, update prompt

## 2.4: token efficiency

Measured on 2026-10-20 against ten days of Kyle's `drift.db` and Claude Code 2.1.299; the facts are under
"Prompt cache" and "Compaction" in `docs/engine-rewrite.md`.

- [x] Images leave the request five at a time, up to 20, so new screenshots no longer rewrite the cache
- [x] One-hour cache on Claude subscriptions until extra usage, as Claude Code does
- [x] A conversation stays on the account whose cache is warm; it returns to the user's order once cold
- [x] Compaction point setting (`compactAt`): automatic at 400k or below a price tier
- [x] A request that misses the cache anyway clears old large tool results
- [x] One-off requests (lean summaries, titles) write no conversation cache; three failed compactions stop the overflow path too
- [x] Large MCP servers' tools deferred behind `tool_search` on Claude 4.5 and later (`tool_reference`)
- [x] Why a request missed the cache is kept on its reply and shown in the context meter
- [x] Tool search on every wire that takes it: Bedrock and Vertex Claude 4.5+, OpenAI GPT-5.4+ (client `tool_search`), and Codex models whose list says so
- [x] GPT-5.6+ cache writes read and priced; one-off requests there ask the provider to write none
- [x] xAI and OpenRouter keep a conversation on one cache (`x-grok-conv-id`, `session_id`); OpenRouter caches Qwen at breakpoints
- [x] Compaction as a policy (automatic, earlier, later) with each model's point shown, and a size per model in its details sheet
- [x] Model settings beside visibility toggles: capability chips, token limits and a price table; short settings descriptions
- [x] Provider options in Settings > Providers: an hour-long Claude cache on Anthropic keys, Bedrock, Vertex and OpenRouter; tool search moved to Settings > Execution
- [x] Model makers' own APIs, after opencode v2's routes: Meta (Responses over SSE), Moonshot and Kimi Code, DeepSeek, MiniMax and its Token Plans (Messages), Alibaba and its coding plans (DashScope); thinking switches offered as `none` and `thinking` where models.dev gives a toggle; Kimi schemas sanitized, Qwen cached at breakpoints; MiniMax Token Plan usage and Kimi Code's China region in usage limits
- [x] Z.AI's coding plan and Zhipu's China routes (`zai-coding-plan`, `zhipuai`, `zhipuai-coding-plan`); a maker's regions and plans are one provider in settings, a tab per route
- [ ] Second tier: Xiaomi and StepFun catalogue routes, Mistral with its 9-character tool ids
- [x] Long sessions stay smooth while streaming: deltas fold for 100 ms (#94), and visibility and tool groups are remembered per message revision
- [x] Drift stays responsive under heavy load: everything the agent starts runs below normal priority, so its builds yield to the window and engine
- [x] The app icon is drawn in the default accent and the running window's taskbar icon follows the theme's accent
- [x] A first run with no workspace says to add one and the composer opens the folder picker, instead of taking text it cannot send
- [x] With no provider connected, the empty chat and the composer explain what a provider is and lead to Settings > Providers, which suggests where to start

## Parity with Claude Code, Codex and opencode

- [ ] `websearch` tool: the model searches without knowing a URL (Claude WebSearch, Codex `web_search`, opencode `websearch`); provider-native search where the wire has it, else a configured search API (the configured API landed in 2.4.0; native search is still open)
- [ ] Plugins add tools: a WIT export declaring tools (name, description, input schema) and a call entry, offered and permission-checked like built-in tools
- [x] Code review (`docs/code-review.md`, evidence in `docs/research/claude-desktop-2.42304.md`):
  - [x] `report_findings` tool: typed findings (file, line, summary, failure scenario, category, verdict, outcome) in the call's metadata, with each finding's line text recorded for anchoring
  - [x] `/review [low|medium|high|max] [target] [--fix] [--comment]` as a built-in skill: branch work plus uncommitted changes by default, finders grouped by diff size, a batched verify pass, a sweep at max, `REVIEW.md` and `AGENTS.md` conventions, `--fix` re-reports outcomes, `--comment` posts inline through `gh`
  - [x] `/audit [low|medium|high|max] [path] [--fix]` as a built-in skill: the whole codebase or one path as it is now, surveyed by the engine into areas balanced across finders, hot spots by churn and size, the same verify, sweep and findings card, walked through on a `files` review source
  - [x] Findings card in the transcript: grouped by file, outcomes, Walk through in diff, Apply fixes, Re-run review
  - [x] Findings layer in the review panel: annotations under their lines, a stepper, Dismiss, and findings whose line moved or changed marked as such
- [ ] `/security-review`: the same flow with a security-focused prompt
- [ ] `/verify`: drive a change end to end (browser pane, dev server) after a review of a diff that runs
- [ ] PR bar: CI status and open review threads for the branch, with `/watch-pr`
- [x] Review panel beside the chat: a turn's changes, uncommitted changes, against a branch or one commit, as unified diffs with foldable unchanged lines; the edited files card opens it
  - [x] Selectable diff text for copying, and an open button per file that opens it in its default app
- [ ] Headless one-shot mode: run one prompt against a workspace from the command line and exit (as `claude -p`, `codex exec`, `opencode run`), with plain text or JSON event output for scripts and CI
- [ ] `/init` that interviews instead of generating: asks the user for build and test commands, conventions and no-go areas, and writes only their answers to `AGENTS.md`, about 30 lines at most, with no summary of the codebase (generated instruction files tend to be long and make results worse)

## 2.5.0: long-running work

From a coordinator project's report on its own runs (`Ona-coord/analysis/DRIFT_WISHLIST.md`), checked against the
code and Claude Code 2.1.317, then decided with Kyle item by item.

- [x] Small bugs: `write` takes a file bash just created, `\\wsl.localhost` edits fall back to a plain write, a file in use is retried briefly, the engine closes running tool rows after a restart, a `task`'s agent keeps its own reasoning level
- [x] Timeouts: a subagent's own `timeout` is honoured up to 1 h, a conversation keeps the user's limit, and a cut value is always reported; a subagent's `process wait` waits up to 1 h
- [x] Subagent cache: 5 minutes until it expires mid-run, then 1 hour for the rest of the run; a setting and an agent's `cacheTtl` force either
- [x] Stop: the button stays while the turn, workers or background commands run; the first press stops the turn, the second (armed after a moment, labelled with what it stops) stops workers and commands; workers left running wake the conversation with their results
- [x] Revert stops only workers started in the reverted turns and drops their results, while a turn runs too; un-revert shows them stopped
- [x] `task` takes `workdir` (the worker's root for bash, paths, grep and glob, the environment block and AGENTS.md), `model` and `effort`
- [x] Grep and glob are bounded: 20 s budget with partial results, early stop, a skip list for heavy and system folders unless named or asked for, files over 10 MB skipped, a cheaper per-file check
- [x] Grep takes Claude Code's options (`output_mode`, `-A`/`-B`/`-C`, `-i`, `type`, `multiline`, `head_limit`, `offset`) and can search ignored folders
- [x] Read: a negative `offset` reads the tail, `pages` reads PDF page ranges; webfetch takes `offset`
- [x] Instruction files on read: no race between parallel reads, content already shown is skipped, template, fixture and example folders are skipped; what was shown outlasts a restart
- [x] MCP servers whose tools are all deferred give their instructions with `tool_search` results, not in every prompt
- [x] Plugin language servers start at the edited file's git root
- [x] Prompts: prefer read and grep over bash, filter build output, `read`'s rule names write and delete, parallel reads and edits, inserting after an anchor, line endings kept, no "one long wait" for subagents
- [x] Waiting, not thinking: an accent hourglass in the sidebar and in the Thinking row, labelled "Waiting on" while only background commands or workers will wake a conversation, or its turn only waits on them; on by default
- [x] Background commands in the dock show how long they have run and open to their output
- [x] Cards above the composer tuck in or stand apart; the todo list, background tasks and rolled back messages can be hidden
- [x] Background commands a restart ended are told to their conversation at the next start, with the command, the end of its log and the log path
- [x] Subagents may delegate in the foreground up to a depth set in Settings (1 to 3, default 3); explore never delegates
- [x] Ultra: a per-conversation toggle that orchestrates subagents on every substantive task and checks their work
- [x] Expanded reads and edits show the file's full path, selectable
- [x] Fetch rows show the site's icon, fetched by the engine from public hosts only
- [x] Find in session highlights the words, opens the folded row an occurrence is in until the cursor moves on, lands on every occurrence (later steps drawn in an earlier group, scrolled output boxes), and starts from the view
- Not doing: an LSP navigation tool, MultiEdit, multi-file read, a context and spend note, tag caps, locks, wake-ups, pinned files, language server include paths

## 2.5.2: what agents kept tripping on

Found in 30 days of `drift.db` (322,000 tool calls).

- [x] Bash on Windows gets its command through the environment: no more changed backslashes and quotes, or heredocs cut at 8186 characters
- [x] An unknown process id is answered with the conversation's processes
- [x] A page whose server is slow to answer is reported still loading, not as a failed navigation
- [x] A grep pattern naming a newline matches across lines instead of being refused
- [x] Hex dumps, disassembly listings, checksums, `cmp`, `diff` and `command -v` count as read-only
- [x] An edit with identical strings says how to insert; the Windows shell note warns that Python writes CRLF

## 2.6.0: what Ona asked for

From the Ona project's wishlist (#22): its GPU job limit and merge and bench locks were kept by hand and by sleep loops.

- [x] Plugins add tools: the `tooling` world's `tools()` and `call-tool`, offered after the built-ins; a `wait` answer is asked again without spending a turn, up to ten minutes (an hour in a subagent)
- [x] `plugins/locks`: a `lock` tool to acquire, release and list named locks; acquiring waits for the holder, and a lock frees at its ttl, when its holder is deleted, or when a subagent holding it finishes
- [x] Subagents per tag: `task` takes `tags` and Settings > Execution caps each tag (`taskTagLimits`, such as gpu 3); past the cap a worker waits queued, in the background or in front, and starts when one with the tag ends or the cap rises
- [x] Waiting without a slot: a background subagent's `bash` with `wake: true` lets it end its turn and give its slot back while the command runs (task state `waiting`); the command's end runs it again
- [x] Keep busy: `/busy <count|off>` sets how many background subagents a chat keeps working; with fewer running or queued, a result or a worker starting to wait tells it to start more
- [x] Settings > Language servers: every built-in, plugin and drift.json server with whether it is installed, running or answers a Check; Install for a missing one whose package manager is here, its guide otherwise, a hover saying what it gives Drift, and a switch
- [x] Slang is part of Drift: `slangd` is a built-in server and its grammar ships with the engine; the Slang plugin is gone from the registry
- [x] A plugin's language server is used as shipped and must say how to get it (install commands, a guide, or why neither); Install runs a plugin's own commands too
- [x] A plugin that declares no settings has no Edit button and no raw JSON editor

## 2.6.0: review fixes

From a whole-system review and two weeks of `drift.db` (162,000 tool calls).

- [x] A project's `instructions` and `skillPaths` are relative paths inside the project, refused before anything is opened; its skills, instructions, agents, commands and `drift.json` follow links only inside it, never into `.git` or secrets
- [x] Language servers start from PATH only, with cmd told to skip the project folder; Check says so for one installed only inside the project; relative PATH entries are never searched
- [x] The SSE endpoint is same-origin like the rest of the API; MCP stdio servers start suspended inside their job
- [x] A plugin that traps or waits past 120 s is started afresh from its compiled component and keeps guarding, at load too; `http.fetch` stops reading at the body cap; `files.write` makes no folders through links out of the workspace
- [x] Tag names are unique ignoring case and spaces; a worker runs under a running ancestor's slot for a tag they share instead of deadlocking
- [x] The lock tool caps `ttl_minutes` at 1440 and `wait_seconds` at 3600
- [x] apply_patch: a missing `@@` context is a miss and each line keeps or takes its neighbours' ending; overlapping matches are ambiguous; grep reads files that are not UTF-8; image tools never replace a file the agent has not read
- [x] Compaction never summarises zero turns and a Stop is not a failure; calls a stopped or unsaved turn never ran are closed; a reply cut off at its output limit runs the calls it finished, unless that cut ends the turn
- [x] A WebSocket silence timeout or connection-limit error no longer moves a conversation to SSE; process output never splits a character
- [x] Snapshots refresh an existing blob's age; long credentials are written in generations so a crash never mixes two; a poisoned store lock rolls back; a backup's conversation ids must have the shape Drift makes
- [x] Paired devices preview files only inside known workspaces; Open file opens only an existing local file and never runs scripts or executables; login lockout counts IPv6 by /64, has a global ceiling that leaves pairing alone, and refuses tunnel connections without an address
- [x] OAuth callbacks escape their page, time out idle connections and ignore any request without the expected state; the browser masks passwords in errors too, before cutting, and as forms and JSON spell them; session search matches text JSON escapes
- [x] Bash and background processes run without the provider keys Drift manages; the user's own tokens pass through
- [x] Each conversation has its own scratch folder, shared with its subagents, spawned threads and forks
- [x] Web search waits for a paused key and runs at most four requests per provider at once; webfetch saves PDFs up to 100 MB; a question without text asks its header
- [x] `/subagent [seq|async] [model] <prompt>` starts a subagent for the user while the agent works; the conversation is told the user started it, and its result arrives like any other
- [x] Settings > Web search > Credits checks every search and fetch key at no cost: credits left per key and in total, renewal dates, refused and rate limited keys; the answers set keys aside or back
- [x] A provider's 403 that is not about the key (Firecrawl's "we do not support this site") no longer sets every key aside, and a refused key is tried again after an hour
- [x] Firefox and Camoufox pane: a new tab takes a blank one kept ready (Camoufox needs 2 s to make one); address bar, back, forward and reload never hold input up; pictures are taken apart from events; clicks wait at most 150 ms on the clipboard; one copy tells the pane once; keys carry their modifiers, so Ctrl+A and Ctrl+C work however Control went down
- [x] `/compact` and retrying a failed compaction run on the model and level the composer shows, not the one the conversation last ran on
- [x] UTF-16 text files (a PowerShell 5 `>` writes them) are read, edited, written and patched as UTF-16, with their byte order and mark; @-mentions and instruction files decode them; binary is still refused
- [x] `/account` works in a new chat before its first message: the pick is set on the chat just before its first prompt, on that provider
- [x] Subagents per tag and a workspace's stored browser sign-ins open as a panel under one row, as Web search lists a provider's keys (`SettingsDisclosure`)
- [x] Keyboard for everything (`docs/shortcuts.md`): sessions (Ctrl+Tab, Ctrl+1..9, Alt+Left/Right), workspaces (Ctrl+Alt+Up/Down), messages (Alt+Up/Down, with Shift by prompt, Ctrl+C copies), Ctrl+Shift+F session search with names or content always shown and arrow keys through results, a keyboard sidebar and menus, picker, panel, rename and sidebar shortcuts, Escape stops a turn, and /mcp opens on its server list again
- [x] A link clicked while another computer is shown opens in this PC's browser, not in the window; a navigation guard keeps the window on Drift's own pages
- [x] Subagents of subagents show in the sidebar, indented under the subagent that started them, while they run, wait on the user or are open
- [x] A call you opened stays in view when the next call groups it: the group opens, and a group keeps your toggle as it grows, regroups or scrolls back in; changing the grouping setting still regroups everything closed

## 2.6.1

- [x] OpenRouter's one-hour cache option applies to Claude only: Qwen is never sent an hour's breakpoint, and GPT, Qwen and DeepSeek there (and Gemini on Vertex) are no longer counted warm for an hour; GPT 5.6 and later there is counted warm for 30 minutes as on OpenAI
- [x] `bash` `detach: true` starts something meant to stay up (Docker Desktop, a browser, a service) outside the command's job, so the shell ending, Stop and Drift closing leave it running; the prompt points models there instead of WMI or scheduled-task workarounds
- [x] Settings > Execution > Turns: retry a cyber refusal once with `.`; refused again, the `.` is removed and the refusal ends the conversation
- [x] Settings > Execution > Web search: an eye on each saved key shows it in full, to copy out (`GET /websearch/keys`)
- [x] Browser pane parity: paste reaches the page as a paste event with its text and files (Camoufox included), files and text dropped from the desktop, element drag and drop in Firefox and Camoufox, sideways wheel in Firefox, input-method composition
- [x] Shell lines that only read skip the undo capture: builtins (`export`, `test`, `sleep`), text tools (`sort`, `jq`, `fd`), listing forms of `git branch`/`tag`/`remote`/`config`, and `--version`/`--help`; a writing line's capture walks the tree once with `git status` (2.1 s to 41 ms for `:` on a 139,000-file repo)
- [x] Less context per step: an unchanged re-read of the same lines answers with a note while the earlier result is still sent; grep's default page stops at 20 KB; shell, fetch and MCP output past 20 KB keeps its first and last 10 KB with the rest in a file
- [x] A summary request cuts long strings in tool inputs and very long texts, so a turn pushed over the window by a huge `write` compacts and carries on instead of failing on refused summaries
- [x] Browser `open` right after `stop` waits for the closing browser and starts a new one instead of failing to open a tab
- [x] A background start answers after 250 ms in bash (1 s in PowerShell) instead of a second; bash errors share the output's pipe, so they keep the order they were written in
- [x] Each step loads its history without sorting every part's JSON (ordered by message id from its index): 13 to 5 ms at 4.7 MB
- [x] Drop-downs work in the browser pane: a press on a `<select>` opens its list drawn in the page, chosen by click or keys, in Chrome, Edge, Firefox and Camoufox
- [x] Google AI Pro/Ultra sign-in through Antigravity: its Gemini models from the account's live list as `antigravity-*`, a suspension shown with its appeal link, spent quota moving to another account
- [x] Tauri 2.13 (tao 0.38, wry 0.58): fixes the random heap-corruption crash (0xc0000374) after hours of use, where Tauri cloned the event loop's non-atomic `Rc` on worker threads until the loop's runner was freed while still running (tauri-apps/tauri#15408)
- [x] Move a running command or subagent to the background (To background on its row) so the turn carries on, or bring a background one to the front (To front on its row or dock entry) so the turn waits for it before its next step
- [x] `/btw <question>`: a side question on the conversation's context, answered in a panel above the composer while the agent keeps working; nothing joins the conversation
- [x] A linked computer opens in a window of its own (the window button beside it in the computer menu): the main window stays on this PC, choosing the computer anywhere shows its window, and This PC there brings the main window forward

## Readability and tooling pass

- [x] Rust 2024 on a pinned toolchain; rustfmt and Prettier at 120 columns; ESLint (import order, complexity 15, Solid reactivity); clippy thresholds and `[workspace.lints]`
- [x] Gates check formatting; CI on `next/**` and pull requests with typos, cargo-deny, cargo-machete and nextest; `drift.json` checks TypeScript with ESLint
- [x] Source-text tests compare code, not layout (`tests/source.ts`)
- [x] Typed tool-call metadata (`ToolMetadata`), same JSON, typed in the generated client
- [x] Shell, importer and headless crates: workspace lints, typed errors, split files, grouped blocks
- [x] ESLint clean, then in the gates and CI
- [x] Engine: workspace lints (parameter structs, split functions, `SAFETY` notes), `session/turn.rs` split, typed errors
- [x] UI speaks the native engine: `shapes.ts` and `native/adapt.ts` removed
- [x] knip clean and in CI
- [x] Large UI files split (`settings.tsx`, `parts.tsx`, `chat.tsx`, `markdown.tsx`, `composer.tsx`)
- [x] Statements grouped into labelled blocks across the engine, UI and tests
