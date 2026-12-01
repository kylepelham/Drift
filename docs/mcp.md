# MCP

The engine runs MCP servers itself (`crates/drift-engine/src/mcp`, on `rmcp`). Settings > MCP
manages them; every change goes through the engine's `/mcp` routes, so the desktop window and
a remote device see the same servers.

## Servers

- Each server is a row in `drift.db` (`mcp_config`): its name, its definition, whether it is
  on, and whether read-only agents may use its tools. A project's files can never add one.
- Transports: stdio (a command with arguments, environment variables and an optional working
  folder), streamable HTTP, and the deprecated HTTP with server-sent events, whose message
  endpoint must be on the configured URL's origin, since posts carry its credentials. A remote server
  that answers in the 2026-07-28 stateless protocol is found by probing; the handshake is the
  fallback. Each row shows the transport and, once connected, the protocol version and mode.
- Environment variable and header values are secrets. The list and its events carry the names
  only, and a save that sends a name without a value keeps the saved one. The eye beside a saved
  value fetches that one value (`GET /mcp/{name}/values/{key}`) into the field, on the computer
  Drift runs on only: a paired device gets 403, so it can use a server's secrets but never read them.
- A remote server that asks for OAuth is signed in from its row; the token is kept in the
  operating system's credential store and renewed by the engine. A pre-registered OAuth app
  (client id, secret, scopes) can be set in the server's edit sheet.
- The row's switch turns a server on or off in every workspace. The plug button acts on the
  open workspace only: it turns the server on there (and connects it) or off there (ending its
  connection there), and the choice is remembered for that workspace across restarts
  (`mcp_workspace`, kept only where it differs from the switch). So a reverse-engineering
  server can stay off by its switch and on in the one workspace that needs it, and no other
  workspace's turns are offered its tools. Flipping the switch clears every workspace's choice.
  A remote server keeps one shared connection while any workspace has it on; a workspace that
  has it off is never offered its tools, prompts or resources. Saving a changed definition
  reconnects it. With no workspace open, the plug connects or disconnects everywhere.
- A stdio server runs once per workspace, in that folder (unless it sets its own working folder),
  with the folder as its root; it starts the first time a workspace needs it and keeps running
  while any window or device has that workspace open. It stops when the workspace is removed, or
  5 minutes after its last use once no window shows the workspace. Connecting from the manager starts it in
  the active workspace, so open a workspace first. Disconnecting stops it everywhere until you
  connect it again. A remote server has one connection for all workspaces. A stdio server is
  owned by a process tree before it runs, so what it starts (npx, uvx) stops with it.

## Tools, prompts and permissions

- A server's tools reach the model as `<server>_<tool>`, in characters every provider takes,
  and keep their names for the rest of the conversation once given.
- A call runs without asking unless a rule for permission kind `mcp` (pattern
  `<server>/<tool>`) says ask or deny; a tool a rule denies outright is never offered.
- Read-only agents (plan, explore) may use a server's read-only tools only when the server is
  trusted: the switch "Plan and Explore may use its read-only tools" in its edit sheet, on for
  a new server. A server's own read-only mark is its claim; the trust is the user's. A call is
  trusted only while its connection was opened from the definition saved now.
- A server's prompts appear as slash commands named `<server>:<prompt>`, their arguments
  filled word by word.
- Instructions a server sends when it connects go into the system prompt, but only for a turn
  that is offered that server's tools.
- A server a bundle brought (`bundle` on the server) is switched on the bundle's screen in
  Settings > Plugins, not here: the list shows one row per bundle with a link to it, and the
  bundle's state sets the server's switch (see Bundles in [extensibility.md](extensibility.md)).

## Servers asking the user

A server can ask the user for input in the middle of a call (MCP elicitation): an
`elicitation/create` request from a 2025 server, or an `input_required` answer from a 2026-07-28
one. Drift asks it on the question card, in the session whose call it is (a worker's in the
worker's), with the server's name as the card's title. The call waits for the answer, so this
card blocks, unlike the questions the model asks.

- Each property of the form is one question: a choice (`enum`, `oneOf` or `enumNames`) its
  options, an array of choices several of them, a boolean Yes or No, numbers and text typed. An
  optional question with fixed options offers Skip. A form with no properties asks only to go on.
- Answers are checked against the schema (required fields, length, number bounds and whole
  numbers, `email`, `uri` and `date` formats) before anything is sent; a bad one asks the card
  again with what was wrong, so Drift advertises schema validation.
- A link request (URL mode) shows the link and a Done button.
- Answering accepts, dismissing the card declines, and Stop cancels. A question that arrives when
  no call of Drift's is running on that connection is declined. When several calls run on one
  connection at once, the newest call's session is asked.
- The server's own timeout for the call still applies while the card waits.

## Registry

The Registry tab lists GitHub's curated MCP servers, most popular first, with ranked search
and the official registry's matches appended. Installing one fills an install sheet for its
remote URL or its npx, uvx or docker command, asks for any value it needs first, and connects
it; a server that asks for sign-in has its sign-in page opened at once.

## Coming from Drift 1.3

Drift 1.3 ran MCP servers through opencode with an approval step. On first launch the importer
brings those servers over, and opencode's own, once each: a server stays on only if it was
enabled in opencode and approved in Drift's old approval step, matched by the exact
fingerprint that step recorded, so nothing that was never allowed starts by itself.
