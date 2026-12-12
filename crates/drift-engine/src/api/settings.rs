use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::error::ApiError;
use crate::Engine;
use crate::background::{HANDOFF_KEY, PROCESSES_KEY, WAKE_KEY};
use crate::browser::BrowserSettings;
use crate::session::compaction::{AUTO_COMPACT_KEY, COMPACT_AT_KEY, CompactAt, MODEL_COMPACT_KEY};
use crate::session::tasks::{BACKGROUND_TASKS_KEY, DELEGATION_DEPTH_KEY, LimitError, MAX_DELEGATION_DEPTH};
use crate::session::turn::provider_options::ProviderOptions;
use crate::session::turn::refusal_retry::RETRY_REFUSALS_KEY;
use crate::session::turn::resume::RESUME_KEY;
use crate::session::turn::warming::PromptCache;

/// Engine-wide preferences the user changes in Settings.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct EngineSettings {
    /// Compact a conversation automatically when it nears its model's context window. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compact: Option<bool>,
    /// Where conversations compact: at most 400k tokens and below a price step, near the window, or earlier. Left out
    /// of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_at: Option<CompactAt>,
    /// Compaction points in tokens for single models, by `provider/model`, in place of `compact_at`'s. A PUT replaces
    /// the whole map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_compact: Option<BTreeMap<String, u64>>,
    /// Load the tools of large MCP servers on request with `tool_search`, on models that take deferred tools. Left out of
    /// a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_search: Option<bool>,
    /// Let `task` run subagents in the background. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_tasks: Option<bool>,
    /// How many background subagents run at once, 1 to 64; more wait for a slot. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_task_limit: Option<usize>,
    /// How many levels of subagents a conversation may have, 1 to 3: at 1 only the conversation delegates, above it
    /// its subagents may too, in the foreground. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_depth: Option<u8>,
    /// How many subagents with each tag `task` gives run at once, 1 to 64 by tag, such as `gpu`; past it, more wait
    /// for one to finish. A PUT replaces the whole map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_tag_limits: Option<BTreeMap<String, usize>>,
    /// Let agents run shell commands in the background and see them with `process`. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_processes: Option<bool>,
    /// A shell command still running at its time limit moves to the background instead of being stopped; only while
    /// background processes are on. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_handoff: Option<bool>,
    /// A subagent may wait on its background command with `wake`, giving up its slot until the command ends; only
    /// while background processes are on. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_wake: Option<bool>,
    /// Every session answers its own asks; only a deny rule still refuses. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_accept_all: Option<bool>,
    /// Registries besides the built-in ones, for a team's own plugins, skills and MCP servers. Left out of a PUT, they stay as they are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_sources: Option<Vec<RegistrySource>>,
    /// Start a turn again after Drift restarts in the middle of it. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_turns: Option<bool>,
    /// A cyber refusal is retried once by sending `.`; refused again, the `.` goes and the refusal stands. Off by
    /// default. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_refusals: Option<bool>,
    /// Prompt cache warming, off by default. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache: Option<PromptCache>,
    /// Each provider's options by provider id. A PUT replaces the providers it names and keeps the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_options: Option<BTreeMap<String, ProviderOptions>>,
    /// The `browser` tool and how its browsers start. Left out of a PUT, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<BrowserSettings>,
}

use crate::config::sources::{RegistrySource, SourceInput};

/// The same settings, with each source's token to store or clear, for a PUT.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct EngineSettingsInput {
    #[serde(default)]
    pub auto_compact: Option<bool>,
    #[serde(default)]
    pub compact_at: Option<CompactAt>,
    #[serde(default)]
    pub model_compact: Option<BTreeMap<String, u64>>,
    #[serde(default)]
    pub tool_search: Option<bool>,
    #[serde(default)]
    pub background_tasks: Option<bool>,
    #[serde(default)]
    pub background_task_limit: Option<usize>,
    #[serde(default)]
    pub delegation_depth: Option<u8>,
    #[serde(default)]
    pub task_tag_limits: Option<BTreeMap<String, usize>>,
    #[serde(default)]
    pub background_processes: Option<bool>,
    #[serde(default)]
    pub shell_handoff: Option<bool>,
    #[serde(default)]
    pub subagent_wake: Option<bool>,
    #[serde(default)]
    pub auto_accept_all: Option<bool>,
    #[serde(default)]
    pub registry_sources: Option<Vec<SourceInput>>,
    #[serde(default)]
    pub prompt_cache: Option<PromptCache>,
    #[serde(default)]
    pub provider_options: Option<BTreeMap<String, ProviderOptions>>,
    #[serde(default)]
    pub resume_turns: Option<bool>,
    #[serde(default)]
    pub retry_refusals: Option<bool>,
    #[serde(default)]
    pub browser: Option<BrowserSettings>,
}

fn current(engine: &Engine) -> EngineSettings {
    EngineSettings {
        auto_compact: Some(engine.auto_compact()),
        compact_at: Some(engine.compact_at()),
        model_compact: Some(engine.model_compact()),
        tool_search: Some(engine.tool_search()),
        background_tasks: Some(engine.background_enabled()),
        background_task_limit: Some(engine.background_limit()),
        delegation_depth: Some(engine.delegation_depth()),
        task_tag_limits: Some(engine.task_tag_limits()),
        background_processes: Some(engine.background_processes()),
        // The stored choice, so turning background processes back on restores it.
        shell_handoff: Some(engine.store.setting(HANDOFF_KEY).ok().flatten().unwrap_or(true)),
        subagent_wake: Some(engine.store.setting(WAKE_KEY).ok().flatten().unwrap_or(true)),
        auto_accept_all: Some(engine.auto_accept_all()),
        registry_sources: Some(engine.registry_sources()),
        prompt_cache: Some(engine.prompt_cache()),
        provider_options: Some(engine.provider_options()),
        resume_turns: Some(engine.resumes_turns()),
        retry_refusals: Some(engine.retries_refusals()),
        browser: Some(engine.browser_settings()),
    }
}

#[utoipa::path(get, path = "/settings", operation_id = "getSettings", responses((status = 200, body = EngineSettings)))]
pub(super) async fn get(State(engine): State<Arc<Engine>>) -> Json<EngineSettings> {
    Json(current(&engine))
}

#[utoipa::path(put, path = "/settings", operation_id = "putSettings", request_body = EngineSettingsInput, responses((status = 200, body = EngineSettings)))]
pub(super) async fn put(
    State(engine): State<Arc<Engine>>,
    Json(body): Json<EngineSettingsInput>,
) -> Result<Json<EngineSettings>, ApiError> {
    // Everything is checked before anything is saved, so a refused request changes nothing.
    refusal(&body)?;
    if let Some(sources) = body.registry_sources.clone() {
        engine
            .set_registry_sources(sources)
            .map_err(|error| ApiError::new(axum::http::StatusCode::BAD_REQUEST, "source", error.to_string()))?;
    }
    put_compaction(&engine, &body)?;
    if let Some(on) = body.tool_search {
        engine.store.set_setting(crate::tool::tool_search::SETTINGS_KEY, &on)?;
    }
    put_tasks(&engine, &body)?;
    if let Some(browser) = &body.browser {
        engine.set_browser_settings(browser)?;
    }
    if let Some(on) = body.background_processes {
        engine.store.set_setting(PROCESSES_KEY, &on)?;
    }
    if let Some(on) = body.shell_handoff {
        engine.store.set_setting(HANDOFF_KEY, &on)?;
    }
    if let Some(on) = body.subagent_wake {
        engine.store.set_setting(WAKE_KEY, &on)?;
    }
    if let Some(on) = body.auto_accept_all {
        engine.set_auto_accept_all(on)?;
    }
    if let Some(on) = body.resume_turns {
        engine.store.set_setting(RESUME_KEY, &on)?;
    }
    if let Some(on) = body.retry_refusals {
        engine.store.set_setting(RETRY_REFUSALS_KEY, &on)?;
    }
    if let Some(cache) = body.prompt_cache {
        engine.set_prompt_cache(&cache)?;
    }
    if let Some(options) = body.provider_options {
        engine.set_provider_options(options)?;
    }
    Ok(Json(current(&engine)))
}

/// Why the request is refused, checked before any of it is saved; registry sources check themselves first.
fn refusal(body: &EngineSettingsInput) -> Result<(), ApiError> {
    if body
        .background_task_limit
        .is_some_and(|limit| !(1..=crate::session::tasks::MAX_BACKGROUND_LIMIT).contains(&limit))
    {
        let why = LimitError::OutOfRange.to_string();
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "background_task_limit", why));
    }
    if body
        .delegation_depth
        .is_some_and(|depth| !(1..=MAX_DELEGATION_DEPTH).contains(&depth))
    {
        let why = format!("the subagent depth is 1 to {MAX_DELEGATION_DEPTH}");
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "delegation_depth", why));
    }
    if body
        .task_tag_limits
        .as_ref()
        .is_some_and(|limits| !crate::session::tasks::valid_tag_limits(limits))
    {
        let why = LimitError::TagOutOfRange.to_string();
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "task_tag_limits", why));
    }
    if let Some(problem) = body.prompt_cache.as_ref().and_then(PromptCache::problem) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "prompt_cache", problem));
    }

    Ok(())
}

fn put_tasks(engine: &Engine, body: &EngineSettingsInput) -> Result<(), ApiError> {
    let refused = |field: &'static str| {
        move |error: LimitError| match error {
            LimitError::Store(error) => error.into(),
            _ => ApiError::new(StatusCode::BAD_REQUEST, field, error.to_string()),
        }
    };
    if let Some(enabled) = body.background_tasks {
        engine.store.set_setting(BACKGROUND_TASKS_KEY, &enabled)?;
    }
    if let Some(limit) = body.background_task_limit {
        engine
            .set_background_limit(limit)
            .map_err(refused("background_task_limit"))?;
    }
    if let Some(depth) = body.delegation_depth {
        engine.store.set_setting(DELEGATION_DEPTH_KEY, &depth)?;
    }
    if let Some(limits) = &body.task_tag_limits {
        engine.set_task_tag_limits(limits).map_err(refused("task_tag_limits"))?;
    }

    Ok(())
}

fn put_compaction(engine: &Engine, body: &EngineSettingsInput) -> Result<(), ApiError> {
    if let Some(enabled) = body.auto_compact {
        engine.store.set_setting(AUTO_COMPACT_KEY, &enabled)?;
    }
    if let Some(compact_at) = body.compact_at {
        engine.store.set_setting(COMPACT_AT_KEY, &compact_at)?;
    }
    if let Some(chosen) = &body.model_compact {
        engine.store.set_setting(MODEL_COMPACT_KEY, chosen)?;
    }
    // Every model in the catalog carries its point, so the context meters move with it.
    if body.compact_at.is_some() || body.model_compact.is_some() {
        engine.hub.publish(crate::event::Event::CatalogUpdated {});
    }

    Ok(())
}

#[derive(Deserialize, utoipa::IntoParams)]
pub(super) struct ToolsQuery {
    /// The workspace whose MCP servers' tools to include besides the built-ins.
    pub workspace: Option<String>,
}

/// A tool an agent's `tools` list can name, as Settings offers it.
#[derive(Serialize, ToSchema)]
pub(super) struct ToolName {
    pub name: String,
    /// The MCP server it comes from; none for a built-in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
}

/// Every tool an agent could be offered: the built-ins of both tool profiles, then the workspace's MCP tools.
#[utoipa::path(get, path = "/tools", operation_id = "listTools", params(ToolsQuery), responses((status = 200, body = Vec<ToolName>)))]
pub(super) async fn tools(
    State(engine): State<Arc<Engine>>,
    axum::extract::Query(query): axum::extract::Query<ToolsQuery>,
) -> Json<Vec<ToolName>> {
    use crate::llm::catalog::ToolProfile;
    let workspace = query
        .workspace
        .as_deref()
        .and_then(|id| engine.store.workspace(id).ok().flatten())
        .map(|workspace| crate::tool::canonical(std::path::Path::new(&workspace.path)));
    let builtin = engine
        .tools
        .offered(ToolProfile::Edit)
        .into_iter()
        .chain(engine.tools.offered(ToolProfile::ApplyPatch))
        .chain(engine.plugin_tools());
    let mcp = engine.mcp.tools(&engine.store, workspace.as_deref());
    let mut names: Vec<ToolName> = Vec::new();
    for tool in builtin.chain(mcp) {
        let name = tool.spec().name;
        if !names.iter().any(|known| known.name == name) {
            names.push(ToolName {
                name,
                server: tool.server().map(str::to_string),
            });
        }
    }
    Json(names)
}

#[derive(Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub(super) struct SourceQuery {
    /// The source's id.
    pub source: String,
}

/// A source's registry document, read by the engine with the source's token and trust settings.
#[utoipa::path(get, path = "/registries/fetch", operation_id = "fetchRegistry", params(SourceQuery), responses((status = 200, body = serde_json::Value)))]
pub(super) async fn fetch_registry(
    State(engine): State<Arc<Engine>>,
    axum::extract::Query(query): axum::extract::Query<SourceQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let source = engine
        .registry_source(&query.source)
        .ok_or_else(|| ApiError::not_found("source"))?;
    engine
        .fetcher()
        .document(&source)
        .await
        .map(Json)
        .map_err(|error| ApiError::new(axum::http::StatusCode::BAD_GATEWAY, "source", error.to_string()))
}

/// The plugins the user's drift.json lists, loaded or with why they are not.
#[utoipa::path(get, path = "/plugins", operation_id = "listPlugins", responses((status = 200, body = Vec<crate::hook::PluginInfo>)))]
pub(super) async fn plugins(State(engine): State<Arc<Engine>>) -> Json<Vec<crate::hook::PluginInfo>> {
    Json(engine.hooks.loaded())
}

/// The grammars plugins add, which the app highlights code with.
#[utoipa::path(get, path = "/grammars", operation_id = "listGrammars", responses((status = 200, body = Vec<crate::hook::Grammar>)))]
pub(super) async fn grammars(State(engine): State<Arc<Engine>>) -> Json<Vec<crate::hook::Grammar>> {
    Json(engine.hooks.grammars())
}

/// Reads drift.json again and loads every plugin afresh, so an edited one runs without a restart.
#[utoipa::path(post, path = "/plugins/reload", operation_id = "reloadPlugins", responses((status = 200, body = Vec<crate::hook::PluginInfo>)))]
pub(super) async fn reload_plugins(State(engine): State<Arc<Engine>>) -> Json<Vec<crate::hook::PluginInfo>> {
    Json(engine.reload_plugins().await)
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct PluginEnabled {
    /// The plugin's entry in drift.json.
    pub path: String,
    pub enabled: bool,
}

/// Installs a plugin from a registry: fetched over https, checked against the hash, listed in drift.json.
#[utoipa::path(post, path = "/plugins/install", operation_id = "installPlugin", request_body = crate::config::plugins::Install, responses((status = 200, body = Vec<crate::hook::PluginInfo>)))]
pub(super) async fn install_plugin(
    State(engine): State<Arc<Engine>>,
    Json(body): Json<crate::config::plugins::Install>,
) -> Result<Json<Vec<crate::hook::PluginInfo>>, ApiError> {
    engine
        .install_plugin(body)
        .await
        .map(Json)
        .map_err(|error| ApiError::new(axum::http::StatusCode::BAD_REQUEST, "plugin", error.to_string()))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub(super) struct PluginPath {
    /// The plugin's entry in drift.json.
    pub path: String,
}

/// Removes a plugin: its drift.json entry and, for one under the plugins directory, its component.
#[utoipa::path(delete, path = "/plugins", operation_id = "removePlugin", params(PluginPath), responses((status = 200, body = Vec<crate::hook::PluginInfo>)))]
pub(super) async fn remove_plugin(
    State(engine): State<Arc<Engine>>,
    axum::extract::Query(query): axum::extract::Query<PluginPath>,
) -> Result<Json<Vec<crate::hook::PluginInfo>>, ApiError> {
    engine
        .remove_plugin(&query.path)
        .await
        .map(Json)
        .map_err(|error| ApiError::new(axum::http::StatusCode::BAD_REQUEST, "plugin", error.to_string()))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct PluginConfig {
    pub path: String,
    pub config: serde_json::Value,
}

/// Replaces a plugin's config object in drift.json.
#[utoipa::path(put, path = "/plugins/config", operation_id = "configurePlugin", request_body = PluginConfig, responses((status = 200, body = Vec<crate::hook::PluginInfo>)))]
pub(super) async fn configure_plugin(
    State(engine): State<Arc<Engine>>,
    Json(body): Json<PluginConfig>,
) -> Result<Json<Vec<crate::hook::PluginInfo>>, ApiError> {
    engine
        .configure_plugin(&body.path, body.config)
        .await
        .map(Json)
        .map_err(|error| ApiError::new(axum::http::StatusCode::BAD_REQUEST, "plugin", error.to_string()))
}

/// The skill packs installed from a registry.
#[utoipa::path(get, path = "/skills/packs", operation_id = "listSkillPacks", responses((status = 200, body = Vec<crate::config::skills::Pack>)))]
pub(super) async fn skill_packs() -> Json<Vec<crate::config::skills::Pack>> {
    Json(crate::config::skills::list())
}

/// Installs a skill pack: its archive is fetched over https and the asked folders are unpacked under the user's skills.
#[utoipa::path(post, path = "/skills/packs", operation_id = "installSkillPack", request_body = crate::config::skills::InstallPack, responses((status = 200, body = Vec<crate::config::skills::Pack>)))]
pub(super) async fn install_skill_pack(
    State(engine): State<Arc<Engine>>,
    Json(body): Json<crate::config::skills::InstallPack>,
) -> Result<Json<Vec<crate::config::skills::Pack>>, ApiError> {
    let source = body.registry.as_deref().and_then(|id| engine.registry_source(id));
    crate::config::skills::install(&engine.fetcher(), source.as_ref(), body)
        .await
        .map_err(|error| ApiError::new(axum::http::StatusCode::BAD_REQUEST, "pack", error.to_string()))?;
    Ok(Json(crate::config::skills::list()))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub(super) struct PackId {
    pub id: String,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub(super) struct SkillsQuery {
    /// The workspace whose own skills to include besides the user's.
    pub workspace: Option<String>,
}

fn workspace_path(engine: &Engine, id: Option<&str>) -> Option<std::path::PathBuf> {
    id.and_then(|id| engine.store.workspace(id).ok().flatten())
        .map(|workspace| std::path::PathBuf::from(workspace.path))
}

/// Every skill the engine offers, packs and the workspace's included, and every one switched off.
#[utoipa::path(get, path = "/skills", operation_id = "listSkills", params(SkillsQuery), responses((status = 200, body = Vec<crate::config::skills::UserSkill>)))]
pub(super) async fn skills(
    State(engine): State<Arc<Engine>>,
    axum::extract::Query(query): axum::extract::Query<SkillsQuery>,
) -> Json<Vec<crate::config::skills::UserSkill>> {
    Json(crate::config::skills::list_skills(
        workspace_path(&engine, query.workspace.as_deref()).as_deref(),
        &engine.disabled_skills(),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct SkillEnabled {
    /// The skill's folder, as listed.
    pub path: String,
    pub enabled: bool,
    /// The workspace the skill belongs to, for one of its own.
    #[serde(default)]
    pub workspace: Option<String>,
}

/// Turns a skill on or off; off, the model is never offered it.
#[utoipa::path(put, path = "/skills/enabled", operation_id = "setSkillEnabled", request_body = SkillEnabled, responses((status = 200, body = Vec<crate::config::skills::UserSkill>)))]
pub(super) async fn set_skill_enabled(
    State(engine): State<Arc<Engine>>,
    Json(body): Json<SkillEnabled>,
) -> Result<Json<Vec<crate::config::skills::UserSkill>>, ApiError> {
    let workspace = workspace_path(&engine, body.workspace.as_deref());
    let folder = crate::config::skills::skill_folder(&body.path, workspace.as_deref())
        .map_err(|error| ApiError::new(axum::http::StatusCode::BAD_REQUEST, "skill", error.to_string()))?;
    engine.set_skill_enabled(&folder, body.enabled)?;
    Ok(Json(crate::config::skills::list_skills(
        workspace.as_deref(),
        &engine.disabled_skills(),
    )))
}

/// Removes a skill pack and every skill it brought.
#[utoipa::path(delete, path = "/skills/packs", operation_id = "removeSkillPack", params(PackId), responses((status = 200, body = Vec<crate::config::skills::Pack>)))]
pub(super) async fn remove_skill_pack(
    axum::extract::Query(query): axum::extract::Query<PackId>,
) -> Result<Json<Vec<crate::config::skills::Pack>>, ApiError> {
    crate::config::skills::remove(&query.id)
        .map_err(|error| ApiError::new(axum::http::StatusCode::BAD_REQUEST, "pack", error.to_string()))?;
    Ok(Json(crate::config::skills::list()))
}

/// Switches one plugin on or off; off, it stays listed and runs nothing.
#[utoipa::path(put, path = "/plugins/enabled", operation_id = "setPluginEnabled", request_body = PluginEnabled, responses((status = 200, body = Vec<crate::hook::PluginInfo>)))]
pub(super) async fn set_plugin_enabled(
    State(engine): State<Arc<Engine>>,
    Json(body): Json<PluginEnabled>,
) -> Result<Json<Vec<crate::hook::PluginInfo>>, ApiError> {
    Ok(Json(engine.set_plugin_enabled(&body.path, body.enabled).await?))
}
