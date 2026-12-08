use rusqlite::Connection;

/// Each entry runs once, in order, inside a transaction; `user_version` records how far we got.
pub(super) const MIGRATIONS: [&str; 60] = [
    "CREATE TABLE IF NOT EXISTS workspace(
        id TEXT PRIMARY KEY,
        path TEXT NOT NULL UNIQUE,
        name TEXT NOT NULL,
        icon TEXT NOT NULL DEFAULT '',
        last_used INTEGER NOT NULL DEFAULT 0,
        removed_at INTEGER
    ) STRICT;",
    "CREATE TABLE session(
        id TEXT PRIMARY KEY,
        workspace_id TEXT NOT NULL,
        parent_id TEXT,
        visibility TEXT NOT NULL CHECK(visibility IN ('hidden', 'sibling')),
        title TEXT NOT NULL,
        agent TEXT NOT NULL,
        model_provider TEXT,
        model_id TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        archived_at INTEGER
    ) STRICT;
    CREATE INDEX idx_session_workspace ON session(workspace_id, archived_at, updated_at);
    CREATE INDEX idx_session_parent ON session(parent_id);
    CREATE TABLE message(
        id TEXT PRIMARY KEY,
        session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
        role TEXT NOT NULL CHECK(role IN ('user', 'assistant')),
        status TEXT NOT NULL,
        model_provider TEXT,
        model_id TEXT,
        usage_json TEXT NOT NULL,
        cost REAL NOT NULL DEFAULT 0,
        error TEXT,
        created_at INTEGER NOT NULL,
        finished_at INTEGER
    ) STRICT;
    CREATE INDEX idx_message_session ON message(session_id, id);
    CREATE TABLE part(
        id TEXT PRIMARY KEY,
        message_id TEXT NOT NULL REFERENCES message(id) ON DELETE CASCADE,
        session_id TEXT NOT NULL,
        json TEXT NOT NULL
    ) STRICT;
    CREATE INDEX idx_part_message ON part(message_id, id);",
    "CREATE TABLE todo(
        session_id TEXT PRIMARY KEY REFERENCES session(id) ON DELETE CASCADE,
        json TEXT NOT NULL,
        updated_at INTEGER NOT NULL
    ) STRICT;",
    "CREATE TABLE submission(
        id TEXT PRIMARY KEY,
        session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
        message_id TEXT NOT NULL,
        payload_hash TEXT NOT NULL,
        created_at INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX idx_session_order ON session(workspace_id, archived_at, updated_at DESC, id DESC);",
    "CREATE TABLE mcp_config(
        name TEXT PRIMARY KEY,
        config_json TEXT NOT NULL,
        enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0, 1)),
        approved_hash TEXT,
        updated_at INTEGER NOT NULL
    ) STRICT;",
    "ALTER TABLE session ADD COLUMN branch_cutoff TEXT;",
    "ALTER TABLE message ADD COLUMN summary INTEGER NOT NULL DEFAULT 0 CHECK(summary IN (0, 1));
    CREATE TABLE setting(
        key TEXT PRIMARY KEY,
        value_json TEXT NOT NULL
    ) STRICT;",
    "ALTER TABLE session ADD COLUMN revert_json TEXT;",
    "CREATE TABLE task(
        id TEXT PRIMARY KEY,
        parent_session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
        session_id TEXT NOT NULL,
        call_id TEXT NOT NULL,
        description TEXT NOT NULL,
        agent TEXT NOT NULL,
        mode TEXT NOT NULL CHECK(mode IN ('foreground', 'background')),
        reason TEXT NOT NULL,
        state TEXT NOT NULL CHECK(state IN ('queued', 'running', 'replied', 'failed', 'stopped', 'interrupted')),
        result TEXT,
        delivered INTEGER NOT NULL DEFAULT 0 CHECK(delivered IN (0, 1)),
        created_at INTEGER NOT NULL,
        finished_at INTEGER,
        UNIQUE(parent_session_id, call_id)
    ) STRICT;
    CREATE INDEX idx_task_parent ON task(parent_session_id, id);
    CREATE INDEX idx_task_pending ON task(state, delivered);",
    "ALTER TABLE task ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;
    CREATE TABLE stop_generation(
        session_id TEXT PRIMARY KEY REFERENCES session(id) ON DELETE CASCADE,
        generation INTEGER NOT NULL
    ) STRICT;",
    "CREATE TABLE staged_file(
        path TEXT PRIMARY KEY,
        created_at INTEGER NOT NULL
    ) STRICT;",
    "ALTER TABLE task ADD COLUMN held INTEGER NOT NULL DEFAULT 0 CHECK(held IN (0, 1));",
    "ALTER TABLE task ADD COLUMN delivery_error TEXT;",
    "CREATE TABLE staged_replacement(
        staged TEXT PRIMARY KEY,
        destination TEXT NOT NULL,
        backup TEXT NOT NULL,
        created_at INTEGER NOT NULL
    ) STRICT;
    DROP TABLE staged_file;",
    "ALTER TABLE staged_replacement ADD COLUMN swapped INTEGER NOT NULL DEFAULT 0 CHECK(swapped IN (0, 1));",
    "ALTER TABLE session ADD COLUMN variant TEXT;",
    "ALTER TABLE message ADD COLUMN agent TEXT;
    UPDATE message SET agent = (SELECT agent FROM session WHERE session.id = message.session_id);",
    "CREATE TABLE queued_prompt(
        submission_id TEXT PRIMARY KEY,
        session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
        payload_hash TEXT NOT NULL,
        prompt_json TEXT NOT NULL,
        error TEXT,
        created_at INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX idx_queued_session ON queued_prompt(session_id);",
    "DROP TABLE queued_prompt;",
    "ALTER TABLE mcp_config DROP COLUMN approved_hash;
    DELETE FROM setting WHERE key = 'mcpApprovalKey';",
    "CREATE TABLE blob(
        hash TEXT PRIMARY KEY,
        data BLOB NOT NULL,
        created_at INTEGER NOT NULL
    ) STRICT;",
    "CREATE TABLE blob_ref(
        hash TEXT NOT NULL,
        message_id TEXT NOT NULL REFERENCES message(id) ON DELETE CASCADE,
        PRIMARY KEY(hash, message_id)
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX idx_blob_ref_message ON blob_ref(message_id);",
    "INSERT OR IGNORE INTO blob_ref(hash, message_id)
     SELECT json_extract(image.value, '$.hash'), part.message_id
     FROM part, json_each(part.json, '$.metadata.images') AS image
     WHERE json_extract(part.json, '$.type') = 'tool_call' AND json_extract(image.value, '$.hash') IS NOT NULL;",
    "ALTER TABLE mcp_config ADD COLUMN era TEXT CHECK(era IN ('stateless', 'legacy'));",
    "ALTER TABLE message ADD COLUMN ending TEXT CHECK(ending IN ('length', 'refused'));
    UPDATE message SET ending = 'length' WHERE status = 'done' AND error LIKE 'The reply stopped at the output limit%';
    UPDATE message SET ending = 'refused' WHERE status = 'done' AND error = 'The provider''s safety filter ended the reply.';",
    "CREATE TABLE read_file(
        session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
        path TEXT NOT NULL,
        PRIMARY KEY(session_id, path)
    ) STRICT, WITHOUT ROWID;",
    // Where each read falls in id order, so a fork carries only the reads its copied history shows.
    "ALTER TABLE read_file ADD COLUMN at INTEGER NOT NULL DEFAULT 0;",
    // The name each MCP tool was given, so a transcript's calls keep meaning one tool.
    "CREATE TABLE mcp_tool_name(
        server TEXT NOT NULL,
        tool TEXT NOT NULL,
        name TEXT NOT NULL UNIQUE,
        PRIMARY KEY(server, tool)
    ) STRICT, WITHOUT ROWID;",
    // Whether read-only agents may use a server's read-only tools; a changed definition clears it.
    "ALTER TABLE mcp_config ADD COLUMN read_only_trusted INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE part ADD COLUMN provider_signature TEXT;",
    // Tool call ids by session, so a provider repeating one (`call_1`, `functions.read:0`) is renamed before it is stored.
    "CREATE INDEX idx_part_call ON part(session_id, json_extract(json, '$.callId')) WHERE json_extract(json, '$.type') = 'tool_call';",
    // A reply written up at a step or repeat limit ends `limit`; the column is swapped, since SQLite cannot widen a CHECK in place.
    "ALTER TABLE message ADD COLUMN ended TEXT CHECK(ended IN ('length', 'refused', 'limit'));
    UPDATE message SET ended = ending;
    ALTER TABLE message DROP COLUMN ending;
    ALTER TABLE message RENAME COLUMN ended TO ending;",
    // Conversations brought in from opencode, kept after a delete so a later import never brings one back.
    "CREATE TABLE imported_session(
        id TEXT PRIMARY KEY,
        imported_at INTEGER NOT NULL
    ) STRICT, WITHOUT ROWID;",
    // An import is written in pages; one interrupted before its last page is redone from the start.
    "ALTER TABLE imported_session ADD COLUMN complete INTEGER NOT NULL DEFAULT 1 CHECK(complete IN (0, 1));",
    // Asks a session answers by itself (secrets and anything outside the workspace still ask).
    "ALTER TABLE session ADD COLUMN auto_accept INTEGER NOT NULL DEFAULT 0 CHECK(auto_accept IN (0, 1));",
    // A workspace's own choice for a server, kept only where it differs from the server's switch.
    "CREATE TABLE mcp_workspace(
        server TEXT NOT NULL REFERENCES mcp_config(name) ON DELETE CASCADE ON UPDATE CASCADE,
        workspace_id TEXT NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
        enabled INTEGER NOT NULL CHECK(enabled IN (0, 1)),
        PRIMARY KEY(server, workspace_id)
    ) STRICT, WITHOUT ROWID;",
    "ALTER TABLE message ADD COLUMN generation_ms INTEGER CHECK(generation_ms >= 0);",
    "ALTER TABLE message ADD COLUMN account TEXT;",
    // What the provider said about a safety refusal: its category, explanation and suggested model.
    "ALTER TABLE message ADD COLUMN refusal_json TEXT;",
    // The bundle that brought the server; its switch belongs to the bundle's screen.
    "ALTER TABLE mcp_config ADD COLUMN bundle TEXT;",
    // The conversation whose prompt cache a fork shares; a worker or spawned thread follows its parent.
    "ALTER TABLE session ADD COLUMN cache_root TEXT;",
    // Each session's frozen system prompt, by source: the hash it began with and the one the model last heard.
    "CREATE TABLE instruction(
        session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
        key TEXT NOT NULL,
        position INTEGER NOT NULL,
        baseline TEXT,
        current TEXT,
        -- Which baseline the row belongs to; an update made against another one is not replayed.
        generation TEXT NOT NULL,
        PRIMARY KEY(session_id, key)
    ) STRICT, WITHOUT ROWID;",
    // A turn under way, removed when it ends: one left at startup was cut off by Drift stopping.
    "CREATE TABLE turn_claim(
        session_id TEXT PRIMARY KEY REFERENCES session(id) ON DELETE CASCADE,
        resumes INTEGER NOT NULL DEFAULT 0
    ) STRICT, WITHOUT ROWID;",
    // Prompts queued behind a running turn, outside the transcript until one starts a turn.
    "CREATE TABLE queued_prompt(
        id TEXT PRIMARY KEY,
        session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        prompt TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        error TEXT
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX queued_prompt_session ON queued_prompt(session_id, position);",
    // The name of the Drift worktree a session works in; none for the workspace folder itself.
    "ALTER TABLE session ADD COLUMN worktree TEXT;",
    // How often a background worker was started again after Drift stopped while it ran.
    "ALTER TABLE task ADD COLUMN restarts INTEGER NOT NULL DEFAULT 0;",
    // Why a reply's request read much less of the prompt cache than the one before it left.
    "ALTER TABLE message ADD COLUMN cache_miss TEXT;",
    // Pasted image numbers and recorded file changes by session, so neither a prompt nor snapshot pruning scans every part.
    "CREATE INDEX idx_part_image ON part(session_id, json_extract(json, '$.image')) WHERE json_extract(json, '$.image') IS NOT NULL;
    CREATE INDEX idx_part_changes ON part(session_id, json_extract(json, '$.metadata.owner'), json_extract(json, '$.metadata.changes'))
        WHERE json_extract(json, '$.metadata.changes') IS NOT NULL;",
    // Replies still streaming, for startup to close without reading every message.
    "CREATE INDEX idx_message_streaming ON message(id) WHERE status = 'streaming';",
    // The files an ended worker changed, kept once read so a task list never reads transcripts again.
    "ALTER TABLE task ADD COLUMN edits TEXT;",
    // The provider account a chat is set to use; its subagents and spawned threads inherit it.
    "ALTER TABLE session ADD COLUMN account TEXT;",
    // The folder a subagent was launched to work in, relative to where its session works.
    "ALTER TABLE session ADD COLUMN workdir TEXT;",
    // The instruction files a session was shown on read, so a restart does not show them again.
    "CREATE TABLE shown_instruction(
        session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
        key TEXT NOT NULL,
        PRIMARY KEY(session_id, key)
    ) STRICT, WITHOUT ROWID;",
    // Background processes running now, so one left at startup was ended by Drift stopping.
    "CREATE TABLE background_process(
        id TEXT PRIMARY KEY,
        session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
        command TEXT NOT NULL,
        description TEXT NOT NULL,
        log TEXT NOT NULL,
        generation INTEGER NOT NULL
    ) STRICT;",
    // Replies Claude held back were timed from their burst of text; no stream is this fast, so they show no rate.
    "UPDATE message SET generation_ms = NULL
     WHERE generation_ms < 50 AND json_extract(usage_json, '$.output') >= 200;",
    // Ultra: the conversation orchestrates subagents on every substantive task.
    "ALTER TABLE session ADD COLUMN ultra INTEGER NOT NULL DEFAULT 0 CHECK(ultra IN (0, 1));",
    "ALTER TABLE task ADD COLUMN tags TEXT;",
    // A subagent waiting on a command it started gives its slot back until the command ends.
    "DROP INDEX idx_task_pending;
     ALTER TABLE task ADD COLUMN status TEXT NOT NULL DEFAULT 'failed'
         CHECK(status IN ('queued', 'running', 'waiting', 'replied', 'failed', 'stopped', 'interrupted'));
     UPDATE task SET status = state;
     ALTER TABLE task DROP COLUMN state;
     ALTER TABLE task RENAME COLUMN status TO state;
     CREATE INDEX idx_task_pending ON task(state, delivered);",
    // How many of its subagents a conversation keeps working; 0 leaves it to the model.
    "ALTER TABLE session ADD COLUMN keep_busy INTEGER NOT NULL DEFAULT 0 CHECK(keep_busy BETWEEN 0 AND 64);",
    // A prompt an agent wrote for its subagent, shown as the Markdown it is.
    "ALTER TABLE message ADD COLUMN from_agent INTEGER NOT NULL DEFAULT 0 CHECK(from_agent IN (0, 1));",
];

#[cfg(test)]
pub(super) const LATEST: i64 = MIGRATIONS.len() as i64;

pub(super) fn apply(conn: &Connection) -> rusqlite::Result<()> {
    let current: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let known = MIGRATIONS.len();
    let Some(current) = usize::try_from(current).ok().filter(|current| *current <= known) else {
        // A newer build's schema may have dropped or renamed what this one reads.
        let why = format!(
            "drift.db has schema version {current}, which this build of Drift does not know (it knows 0 to {known})"
        );
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
            Some(why),
        ));
    };

    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let version = index as i64 + 1;
        conn.execute_batch(&format!("BEGIN; {sql} PRAGMA user_version = {version}; COMMIT;"))?;
    }

    Ok(())
}
