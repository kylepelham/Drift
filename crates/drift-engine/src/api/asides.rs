//! Side questions: an answer from the conversation's model beside the conversation, never part of it.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::error::ApiError;
use crate::Engine;
use crate::session::turn::aside::AsideError;

#[derive(Deserialize, ToSchema)]
pub(super) struct AsideBody {
    pub question: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct AsideAnswer {
    pub answer: String,
    /// What it cost, which the conversation's total now includes.
    pub cost: f64,
}

/// Asks the conversation's model a side question on what the conversation holds, with no tools, while any turn goes
/// on; neither the question nor the answer is saved. 400 for an empty question, 502 when the model gave no answer.
#[utoipa::path(post, path = "/sessions/{id}/aside", operation_id = "askAside", request_body = AsideBody, responses((status = 200, body = AsideAnswer), (status = 400), (status = 404), (status = 502)))]
pub(super) async fn ask(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
    Json(body): Json<AsideBody>,
) -> Result<Json<AsideAnswer>, ApiError> {
    let question = body.question.trim();
    if question.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "aside", "ask a question"));
    }

    match engine.ask_aside(&id, question).await {
        Ok(aside) => Ok(Json(AsideAnswer {
            answer: aside.answer,
            cost: aside.cost,
        })),
        Err(AsideError::Turn(error)) => Err(error.into()),
        Err(AsideError::NoSession) => Err(ApiError::not_found("session")),
        Err(AsideError::Failed(why)) => Err(ApiError::new(StatusCode::BAD_GATEWAY, "aside", why)),
    }
}
