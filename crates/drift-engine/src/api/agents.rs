//! The user's own agent files: Settings adds agents, removes them, and turns Drift's off and on again.
//! The next turn, and the next `GET /workspaces/{id}/config`, read the files again.

use axum::Json;
use axum::extract::Path;
use axum::http::StatusCode;

use super::error::ApiError;
use crate::config::agent_files::{self, AgentFileError, NewAgent};

impl From<AgentFileError> for ApiError {
    fn from(error: AgentFileError) -> Self {
        let (status, code) = match &error {
            AgentFileError::InvalidName | AgentFileError::InvalidKind | AgentFileError::TooLong => {
                (StatusCode::BAD_REQUEST, "invalid")
            }
            AgentFileError::Exists(_) => (StatusCode::CONFLICT, "exists"),
            AgentFileError::Required(_) => (StatusCode::CONFLICT, "required"),
            AgentFileError::Missing(_) => (StatusCode::NOT_FOUND, "not_found"),
            AgentFileError::NoHome | AgentFileError::Io { .. } => (StatusCode::INTERNAL_SERVER_ERROR, "file"),
        };
        Self::new(status, code, error.to_string())
    }
}

/// Writes `~/.config/drift/agents/<name>.md`.
#[utoipa::path(post, path = "/agents", operation_id = "createAgent", request_body = NewAgent, responses((status = 204), (status = 400, body = super::error::ErrorBody), (status = 409, body = super::error::ErrorBody)))]
pub(super) async fn create(Json(agent): Json<NewAgent>) -> Result<StatusCode, ApiError> {
    agent_files::create(&agent)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Turns agent `name` off for every workspace with a file of `disable: true`.
#[utoipa::path(post, path = "/agents/{name}/disable", operation_id = "disableAgent", responses((status = 204), (status = 400, body = super::error::ErrorBody), (status = 409, body = super::error::ErrorBody)))]
pub(super) async fn disable(Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    agent_files::disable(&name)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Removes the user's file for `name`, whether it defines the agent or turns it off.
#[utoipa::path(delete, path = "/agents/{name}", operation_id = "deleteAgentFile", responses((status = 204), (status = 400, body = super::error::ErrorBody), (status = 404, body = super::error::ErrorBody)))]
pub(super) async fn delete(Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    agent_files::delete(&name)?;
    Ok(StatusCode::NO_CONTENT)
}
