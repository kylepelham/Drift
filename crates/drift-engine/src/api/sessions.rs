use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::error::ApiError;
use crate::Engine;
use crate::event::Event;
use crate::session::backup::{Backup, Restored};
use crate::session::command::subagent::SubagentStart;
use crate::session::compaction::ModelChoice;
use crate::session::revert::Undone;
use crate::session::tasks::TaskRecord;
use crate::session::turn::{Prompt, Receipt};
use crate::session::types::{MessageWithParts, ModelRef, Session, Visibility};
use crate::store::{NewSession, Purge, SessionFilter};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;

#[derive(Deserialize, IntoParams)]
pub(super) struct ListQuery {
    /// Restrict to one workspace; omit for every workspace.
    pub workspace: Option<String>,
    /// Archived sessions instead of live ones.
    #[serde(default)]
    pub archived: bool,
    /// Page: sessions updated before this session id.
    pub before: Option<String>,
    pub limit: Option<usize>,
    /// Only the sessions this one launched or spawned.
    pub parent: Option<String>,
    /// `active` leaves out subagents' transcripts, except those whose newest worker is queued or running.
    #[param(inline)]
    pub subagents: Option<SubagentFilter>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(super) enum SubagentFilter {
    All,
    Active,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NewSessionBody {
    pub workspace_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub model: Option<ModelRef>,
    /// `build` unless the workspace defines others; see the workspace config.
    #[serde(default)]
    pub agent: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct PatchSession {
    pub title: Option<String>,
    pub model: Option<ModelRef>,
    pub agent: Option<String>,
    pub archived: Option<bool>,
    /// Answer this session's asks, and its subagents', except secrets and anything outside the workspace.
    #[serde(default)]
    pub auto_accept: Option<bool>,
    /// Ultra: on every substantive task the conversation orchestrates subagents, cost no object.
    #[serde(default)]
    pub ultra: Option<bool>,
    /// How many of its background subagents the conversation keeps working, 0 to 64; 0 turns it off.
    #[serde(default)]
    pub keep_busy: Option<u8>,
    /// The provider account this chat uses while it has usage left, by account id; null leaves it to the account
    /// order. Left out, it stays as it is.
    #[serde(default, deserialize_with = "crate::session::turn::present")]
    #[schema(value_type = Option<String>, nullable = true)]
    pub account: Option<Option<String>>,
}

#[derive(Deserialize, IntoParams)]
pub(super) struct MessagesQuery {
    /// Page: messages before this message id.
    pub before: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Aborted {
    pub aborted: bool,
}

#[utoipa::path(get, path = "/sessions", operation_id = "listSessions", params(ListQuery), responses((status = 200, body = Vec<Session>)))]
pub(super) async fn list(
    State(engine): State<Arc<Engine>>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Vec<Session>>, ApiError> {
    let mut sessions = engine.store.sessions(SessionFilter {
        workspace_id: query.workspace.as_deref(),
        archived: query.archived,
        before: query.before.as_deref(),
        limit: query.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT),
        parent_id: query.parent.as_deref(),
        active_subagents: query.subagents == Some(SubagentFilter::Active),
    })?;

    for session in &mut sessions {
        session.running = engine.turns.is_running(&session.id);
    }
    Ok(Json(sessions))
}

#[utoipa::path(post, path = "/sessions", operation_id = "createSession", request_body = NewSessionBody, responses((status = 201, body = Session)))]
pub(super) async fn create(
    State(engine): State<Arc<Engine>>,
    Json(body): Json<NewSessionBody>,
) -> Result<(StatusCode, Json<Session>), ApiError> {
    let workspace = engine
        .store
        .workspace(&body.workspace_id)?
        .ok_or_else(|| ApiError::not_found("workspace"))?;
    // The workspace's default agent, read only when the body names none.
    let config = body
        .agent
        .is_none()
        .then(|| engine.workspace_config(&crate::tool::canonical(std::path::Path::new(&workspace.path))));
    let agent = body
        .agent
        .as_deref()
        .or_else(|| config.as_ref().map(crate::config::Config::default_agent))
        .unwrap_or("build");

    let session = engine.store.create_session(NewSession {
        workspace_id: &body.workspace_id,
        parent_id: None,
        visibility: Visibility::Sibling,
        title: &body.title,
        agent,
        model: body.model.as_ref(),
    })?;
    engine.hub.publish(Event::SessionCreated {
        session: session.clone(),
    });
    Ok((StatusCode::CREATED, Json(session)))
}

/// The session, or 404 when there is none by that id.
fn known(engine: &Engine, id: &str) -> Result<Session, ApiError> {
    engine.store.session(id)?.ok_or_else(|| ApiError::not_found("session"))
}

#[utoipa::path(get, path = "/sessions/{id}", operation_id = "getSession", responses((status = 200, body = Session), (status = 404)))]
pub(super) async fn get(State(engine): State<Arc<Engine>>, Path(id): Path<String>) -> Result<Json<Session>, ApiError> {
    let mut session = known(&engine, &id)?;
    session.running = engine.turns.is_running(&id);
    Ok(Json(session))
}

#[utoipa::path(patch, path = "/sessions/{id}", operation_id = "updateSession", request_body = PatchSession, responses((status = 200, body = Session), (status = 404)))]
pub(super) async fn update(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(body): Json<PatchSession>,
) -> Result<Json<Session>, ApiError> {
    if let Some(Some(account)) = &body.account
        && engine.credentials.listed(account).is_none()
    {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid", "no such account"));
    }
    if body
        .keep_busy
        .is_some_and(|count| usize::from(count) > crate::session::tasks::MAX_BACKGROUND_LIMIT)
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid",
            format!("keepBusy is 0 to {}", crate::session::tasks::MAX_BACKGROUND_LIMIT),
        ));
    }
    let mut session = engine
        .store
        .update_session(&id, body.title.as_deref(), body.model.as_ref(), body.agent.as_deref())?
        .ok_or_else(|| ApiError::not_found("session"))?;

    if let Some(archived) = body.archived {
        if archived {
            engine.abort(&id);
            engine.stop_warming(&id);
            engine.processes.stop_session(&id);
            engine.browsers.stop_session(&id);
            engine.permissions.forget_session(&id);
        }
        session = engine
            .store
            .set_session_archived(&id, archived)?
            .ok_or_else(|| ApiError::not_found("session"))?;
    }
    if let Some(on) = body.auto_accept {
        session = engine
            .set_session_auto_accept(&id, on)?
            .ok_or_else(|| ApiError::not_found("session"))?;
    }
    if let Some(on) = body.ultra {
        session = engine
            .store
            .set_session_ultra(&id, on)?
            .ok_or_else(|| ApiError::not_found("session"))?;
    }
    if let Some(count) = body.keep_busy {
        session = engine
            .set_keep_busy(&id, count)?
            .ok_or_else(|| ApiError::not_found("session"))?;
    }
    if let Some(account) = &body.account {
        session = engine
            .store
            .set_session_account(&id, account.as_deref())?
            .ok_or_else(|| ApiError::not_found("session"))?;
    }

    engine.hub.publish(Event::SessionUpdated {
        session: session.clone(),
    });
    // A model or agent chosen now may be what an owed result was waiting for.
    engine.retry_deliveries(Some(&id));
    Ok(Json(session))
}

#[utoipa::path(get, path = "/sessions/{id}/messages", operation_id = "listMessages", params(MessagesQuery), responses((status = 200, body = Vec<MessageWithParts>), (status = 404)))]
pub(super) async fn messages(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Query(query): Query<MessagesQuery>,
) -> Result<Json<Vec<MessageWithParts>>, ApiError> {
    known(&engine, &id)?;

    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
    Ok(Json(engine.store.messages(&id, query.before.as_deref(), limit)?))
}

/// Admits the prompt into the running turn, which switches to any model, agent or level it names from its next request, or starts a turn.
#[utoipa::path(post, path = "/sessions/{id}/turns", operation_id = "submitTurn", request_body = Prompt, responses((status = 202, body = Receipt), (status = 409), (status = 404)))]
pub(super) async fn submit(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(prompt): Json<Prompt>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    // Worker results, answers and tool calls are the engine's to write, never a client's to claim.
    if prompt.parts.iter().any(crate::session::types::Part::is_engine_origin) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid",
            "a prompt carries text and files only",
        ));
    }
    Ok((StatusCode::ACCEPTED, Json(engine.submit(&id, prompt).await?)))
}

#[derive(Deserialize, IntoParams)]
pub(super) struct AbortQuery {
    /// `turn` stops only the turn, so background workers run on and their results still wake it; by default the
    /// turn, its workers and its background commands all stop.
    #[serde(default)]
    #[param(inline)]
    pub only: Option<AbortOnly>,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(super) enum AbortOnly {
    Turn,
}

#[utoipa::path(post, path = "/sessions/{id}/abort", operation_id = "abortTurn", params(AbortQuery), responses((status = 200, body = Aborted)))]
pub(super) async fn abort(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Query(query): Query<AbortQuery>,
) -> Json<Aborted> {
    if query.only.is_some() {
        return Json(Aborted {
            aborted: engine.stop_turn(&id),
        });
    }
    let commands = engine.processes.stop_session(&id);

    Json(Aborted {
        aborted: engine.abort(&id) || commands,
    })
}

#[derive(Deserialize, ToSchema)]
pub(super) struct RetryModelBody {
    pub model: ModelRef,
    /// The variant to retry at, by name: absent keeps the turn's, null asks for the model's default.
    #[serde(default, deserialize_with = "crate::session::turn::present")]
    #[schema(value_type = Option<String>, nullable = true)]
    pub variant: Option<Option<String>>,
}

/// Moves a turn that is waiting to retry onto another model; it retries at once and the session keeps
/// the model. 409 when nothing is waiting to retry; 400 or 401 when the model cannot be used.
#[utoipa::path(post, path = "/sessions/{id}/retry", operation_id = "switchRetryModel", request_body = RetryModelBody, responses((status = 204), (status = 400), (status = 401), (status = 409)))]
pub(super) async fn switch_retry_model(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(body): Json<RetryModelBody>,
) -> Result<StatusCode, ApiError> {
    engine.switch_retry_model(&id, &body.model, body.variant).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct RevertBody {
    /// The prompt to go back to; it and everything after it are hidden.
    pub message_id: String,
    /// Move only the conversation: every file stays as it is now.
    #[serde(default)]
    pub keep_files: bool,
}

/// Undoes the conversation back to a prompt or compaction, and the files its turns and subagents
/// changed. Files changed by someone else since are kept and listed. Again while undone moves the point.
#[utoipa::path(post, path = "/sessions/{id}/revert", operation_id = "revertSession", request_body = RevertBody, responses((status = 200, body = Undone), (status = 400), (status = 404), (status = 409)))]
pub(super) async fn revert(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(body): Json<RevertBody>,
) -> Result<Json<Undone>, ApiError> {
    let undone = if body.keep_files {
        engine.revert_keeping_files(&id, &body.message_id).await
    } else {
        engine.revert(&id, &body.message_id).await
    };
    Ok(Json(undone?))
}

/// Redoes everything an undo hid, files included, keeping any changed since.
#[utoipa::path(post, path = "/sessions/{id}/unrevert", operation_id = "unrevertSession", responses((status = 200, body = Undone), (status = 404), (status = 409)))]
pub(super) async fn unrevert(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
) -> Result<Json<Undone>, ApiError> {
    Ok(Json(engine.unrevert(&id).await?))
}

/// Summarises the older history now, on the model and level given, else the conversation's. Runs as the session's
/// job: 409 while a turn runs, Stop cancels it.
#[utoipa::path(post, path = "/sessions/{id}/compact", operation_id = "compactSession", request_body(content = Option<ModelChoice>), responses((status = 202), (status = 404), (status = 409)))]
pub(super) async fn compact(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    choice: Option<Json<ModelChoice>>,
) -> Result<StatusCode, ApiError> {
    engine.start_compaction(&id, choice.map(|Json(choice)| choice).unwrap_or_default())?;
    Ok(StatusCode::ACCEPTED)
}

#[utoipa::path(get, path = "/sessions/{id}/todos", operation_id = "listTodos", responses((status = 200, body = Vec<crate::session::types::Todo>), (status = 404)))]
pub(super) async fn todos(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
) -> Result<Json<Vec<crate::session::types::Todo>>, ApiError> {
    known(&engine, &id)?;

    Ok(Json(engine.store.todos(&id)?))
}

/// Every worker the session launched, oldest first, finished ones included, each without its result.
#[utoipa::path(get, path = "/sessions/{id}/tasks", operation_id = "listTasks", responses((status = 200, body = Vec<TaskRecord>), (status = 404)))]
pub(super) async fn tasks(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
) -> Result<Json<Vec<TaskRecord>>, ApiError> {
    known(&engine, &id)?;
    Ok(Json(engine.listed_tasks(&id)?))
}

#[utoipa::path(get, path = "/tasks/{id}", operation_id = "getTask", responses((status = 200, body = TaskRecord), (status = 404)))]
pub(super) async fn task(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
) -> Result<Json<TaskRecord>, ApiError> {
    let task = engine.store.task(&id)?.ok_or_else(|| ApiError::not_found("task"))?;

    Ok(Json(engine.with_edits(task)?))
}

/// Stops one worker and nothing else: a queued one never starts, a running one stops as its turn would.
#[utoipa::path(post, path = "/tasks/{id}/abort", operation_id = "abortTask", responses((status = 200, body = TaskRecord), (status = 404)))]
pub(super) async fn abort_task(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
) -> Result<Json<TaskRecord>, ApiError> {
    engine.store.task(&id)?.ok_or_else(|| ApiError::not_found("task"))?;

    Ok(Json(engine.stop_task(&id)?))
}

#[derive(Deserialize, IntoParams)]
pub(super) struct DeleteQuery {
    /// Only while the session is still archived: the archive purge, which a restore must always win against. 409 if it is not.
    #[serde(default)]
    pub archived: bool,
}

/// Permanent removal, for archived sessions past their retention. Live turns are aborted first.
#[utoipa::path(delete, path = "/sessions/{id}", operation_id = "deleteSession", params(DeleteQuery), responses((status = 204), (status = 404), (status = 409)))]
pub(super) async fn delete(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Query(query): Query<DeleteQuery>,
) -> Result<StatusCode, ApiError> {
    let session = engine
        .store
        .session(&id)?
        .ok_or_else(|| ApiError::not_found("session"))?;
    if query.archived && session.archived_at.is_none() {
        return Err(restored());
    }
    let worktree = session.worktree.map(|name| (session.workspace_id, name));

    // The turn has stopped before its rows go, so it never writes into a session that is gone.
    let removed = engine
        .exclusively(&id, async { Ok(remove_rows(&engine, &id, query.archived)) })
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::CONFLICT,
                "busy",
                "the session's turn did not stop; it is kept",
            )
        })?;
    removed?;
    engine.stop_warming(&id);
    engine.processes.stop_session(&id);
    engine.browsers.stop_session(&id);
    engine.permissions.forget_session(&id);
    engine.questions.forget_session(&id);

    engine.hub.publish(Event::SessionDeleted { session_id: id });
    if let Some((workspace_id, name)) = worktree {
        engine.retire_worktree(&workspace_id, &name).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn remove_rows(engine: &Engine, id: &str, archived: bool) -> Result<(), ApiError> {
    if !archived {
        return if engine.store.delete_session(id)? {
            Ok(())
        } else {
            Err(ApiError::not_found("session"))
        };
    }

    match engine.store.purge_archived(id)? {
        Purge::Deleted => Ok(()),
        Purge::Active => Err(restored()),
        Purge::Missing => Err(ApiError::not_found("session")),
    }
}

fn restored() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "active", "the session was restored; it is kept")
}

#[derive(Deserialize, ToSchema)]
pub(super) struct CommandBody {
    pub name: String,
    #[serde(default)]
    pub arguments: String,
    #[serde(default)]
    pub model: Option<ModelRef>,
}

/// Expands a workspace command's template, or has an MCP server fill its prompt, and submits it as a turn.
#[utoipa::path(post, path = "/sessions/{id}/command", operation_id = "runCommand", request_body = CommandBody, responses((status = 202, body = Receipt), (status = 404), (status = 502)))]
pub(super) async fn command(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(body): Json<CommandBody>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    Ok((
        StatusCode::ACCEPTED,
        Json(
            engine
                .execute_command(&id, &body.name, &body.arguments, body.model)
                .await?,
        ),
    ))
}

#[derive(Deserialize, ToSchema)]
pub(super) struct SubagentBody {
    /// What was typed after `/subagent`: `[seq|async] [model] <prompt>`.
    #[serde(default)]
    pub arguments: String,
}

/// Starts the user's own subagent as `task` would: `async` (the default) in the background, `seq` as the next turn.
#[utoipa::path(post, path = "/sessions/{id}/subagent", operation_id = "startSubagent", request_body = SubagentBody, responses((status = 202, body = SubagentStart), (status = 400), (status = 404)))]
pub(super) async fn subagent(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(body): Json<SubagentBody>,
) -> Result<(StatusCode, Json<SubagentStart>), ApiError> {
    Ok((
        StatusCode::ACCEPTED,
        Json(engine.start_subagent(&id, &body.arguments).await?),
    ))
}

#[derive(Deserialize, ToSchema)]
pub(super) struct SpawnBody {
    /// What the new thread should do; it starts with a copy of this conversation and works out what it needs.
    pub instruction: String,
}

/// Spawns a thread from this conversation and starts it at once. It runs on its own from then on.
#[utoipa::path(post, path = "/sessions/{id}/spawn", operation_id = "spawnThread", request_body = SpawnBody, responses((status = 201, body = Session), (status = 400), (status = 404)))]
pub(super) async fn spawn(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(body): Json<SpawnBody>,
) -> Result<(StatusCode, Json<Session>), ApiError> {
    Ok((StatusCode::CREATED, Json(engine.spawn(&id, &body.instruction).await?)))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ForkBody {
    /// Copy through this message; default is the last finished one, leaving out a turn in flight.
    #[serde(default)]
    pub at_message: Option<String>,
}

/// Copies finished history into a new, independent conversation.
#[utoipa::path(post, path = "/sessions/{id}/fork", operation_id = "forkSession", request_body = ForkBody, responses((status = 201, body = Session), (status = 400), (status = 404)))]
pub(super) async fn fork(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(body): Json<ForkBody>,
) -> Result<(StatusCode, Json<Session>), ApiError> {
    Ok((StatusCode::CREATED, Json(engine.fork(&id, body.at_message.as_deref())?)))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct MoveBody {
    pub workspace_id: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Moved {
    /// The session and the subagents that moved with it.
    pub moved: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ExportBody {
    pub ids: Vec<String>,
}

/// The sessions, with their subagents, as one backup file's contents.
#[utoipa::path(post, path = "/sessions/export", operation_id = "exportSessions", request_body = ExportBody, responses((status = 200, body = Backup), (status = 404)))]
pub(super) async fn export_sessions(
    State(engine): State<Arc<Engine>>,
    Json(body): Json<ExportBody>,
) -> Result<Json<Backup>, ApiError> {
    Ok(Json(engine.export_sessions(&body.ids)?))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ImportBody {
    pub workspace_id: String,
    pub backup: Backup,
}

/// Restores a backup into a workspace; sessions already here are skipped, never overwritten.
#[utoipa::path(post, path = "/sessions/import", operation_id = "importSessions", request_body = ImportBody, responses((status = 200, body = Restored), (status = 400), (status = 404)))]
pub(super) async fn import_sessions(
    State(engine): State<Arc<Engine>>,
    Json(body): Json<ImportBody>,
) -> Result<Json<Restored>, ApiError> {
    let engine = engine.clone();
    let restored = tokio::task::spawn_blocking(move || engine.import_sessions(body.backup, &body.workspace_id))
        .await
        .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "import", error.to_string()))??;

    Ok(Json(restored))
}

/// Moves a session and its subagents to another workspace. 409 while any of them is running.
#[utoipa::path(post, path = "/sessions/{id}/move", operation_id = "moveSession", request_body = MoveBody, responses((status = 200, body = Moved), (status = 404), (status = 409)))]
pub(super) async fn move_session(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(body): Json<MoveBody>,
) -> Result<Json<Moved>, ApiError> {
    Ok(Json(Moved {
        moved: engine.move_session(&id, &body.workspace_id)?,
    }))
}
