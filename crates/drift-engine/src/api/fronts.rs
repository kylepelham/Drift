//! The user's moves between the front and the background: a call the turn waits for goes on in the background, or
//! the turn waits for a command or subagent it left there.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use utoipa::ToSchema;

use super::error::ApiError;
use crate::Engine;
use crate::session::front::{Front, FrontError};

impl From<FrontError> for ApiError {
    fn from(error: FrontError) -> Self {
        let (status, code) = match &error {
            FrontError::NoCall | FrontError::NotRunning => (StatusCode::NOT_FOUND, "not_running"),
            FrontError::Idle => (StatusCode::CONFLICT, "idle"),
            FrontError::Off => (StatusCode::CONFLICT, "background_off"),
            FrontError::Store(_) => (StatusCode::INTERNAL_SERVER_ERROR, "store"),
        };

        ApiError::new(status, code, error.to_string())
    }
}

/// A shell command or subagent the turn is waiting for goes on in the background: its call returns now and the turn
/// carries on. 404 when no such call runs in front, 409 when background work is off in Settings.
#[utoipa::path(post, path = "/sessions/{id}/calls/{call_id}/background", operation_id = "moveCallToBackground", responses((status = 204), (status = 404), (status = 409)))]
pub(super) async fn to_background(
    State(engine): State<Arc<Engine>>,
    Path((id, call_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    engine.to_background(&id, &call_id)?;

    Ok(StatusCode::NO_CONTENT)
}

/// One background command or subagent of the conversation; exactly one of the two.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct FrontBody {
    pub process_id: Option<String>,
    pub task_id: Option<String>,
}

/// The running turn waits for this command or subagent before its next step, as if it had waited for it all along.
/// 404 when it is not one of the conversation's running ones, 409 when the conversation is not working now.
#[utoipa::path(post, path = "/sessions/{id}/front", operation_id = "bringToFront", request_body = FrontBody, responses((status = 204), (status = 400), (status = 404), (status = 409)))]
pub(super) async fn to_front(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(body): Json<FrontBody>,
) -> Result<StatusCode, ApiError> {
    let front = match (body.process_id, body.task_id) {
        (Some(process), None) => Front::Process(process),
        (None, Some(task)) => Front::Task(task),
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "front",
                "name exactly one of processId and taskId",
            ));
        }
    };
    engine.to_front(&id, front)?;

    Ok(StatusCode::NO_CONTENT)
}
