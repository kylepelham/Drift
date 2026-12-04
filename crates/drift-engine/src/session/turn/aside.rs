//! Side questions (`/btw`): one answer from the conversation's own model, on everything the conversation has seen,
//! asked beside it and never part of it. A turn running meanwhile goes on untouched, and nothing is saved.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::Prompt;
use crate::Engine;
use crate::llm::{Block, Role};
use crate::session::convert;
use crate::session::oneshot::SendOptions;

/// What the question is wrapped in, so the model answers from what it knows and promises nothing.
const NOTE: &str = "<system-reminder>This is a side question from the user, asked beside the conversation. Answer it \
directly in a single response.

- You are a separate instance answering this one question. The conversation is not interrupted: whatever it is doing \
goes on without you, and a call above without a result is still running, not interrupted.
- You have no tools: you cannot read files, run commands, search or act. Answer only from what this conversation \
already holds.
- There is no follow-up turn. Never say \"Let me check\" or promise to do anything; if you do not know, say so.</system-reminder>

";
/// The earlier side questions of a conversation sent with the next one, so a follow-up makes sense.
const KEPT: usize = 20;
const TIMEOUT: Duration = Duration::from_secs(300);

/// Each conversation's earlier side questions and their answers, for this run of Drift only.
#[derive(Default)]
pub(crate) struct Asides(Mutex<HashMap<String, Vec<(String, String)>>>);

/// A side question's answer and what it cost, which is added to the conversation's total.
pub struct Aside {
    pub answer: String,
    pub cost: f64,
}

#[derive(Debug, thiserror::Error)]
pub enum AsideError {
    #[error(transparent)]
    Turn(#[from] super::TurnError),
    #[error("the conversation is gone")]
    NoSession,
    #[error("{0}")]
    Failed(String),
}

impl Engine {
    /// Asks `question` beside the conversation as its next step would ask, so its prompt cache serves the history,
    /// with no tool to use; the answer is kept only for the next side question.
    pub async fn ask_aside(self: &Arc<Self>, session_id: &str, question: &str) -> Result<Aside, AsideError> {
        let prompt = Prompt {
            parts: Vec::new(),
            model: None,
            variant: None,
            agent: None,
            submission_id: None,
            worktree: false,
        };
        let plan = self.plan(session_id, &prompt).await?;
        let window = self.request_window(session_id).ok_or(AsideError::NoSession)?;
        let started = self
            .turns
            .began(session_id)
            .or_else(|| self.store.newest_prompt(session_id).ok().flatten());
        let (mut request, _) = self.step_request(&plan, window, started.as_deref(), None);
        let earlier = self.turns.asides.earlier(session_id);
        for (asked, answered) in &earlier {
            convert::push(
                &mut request.messages,
                Role::User,
                vec![Block::Text(format!("{NOTE}{asked}"))],
            );
            convert::push(
                &mut request.messages,
                Role::Assistant,
                vec![Block::Text(answered.clone())],
            );
        }
        convert::push(
            &mut request.messages,
            Role::User,
            vec![Block::Text(format!("{NOTE}{question}"))],
        );

        let options = SendOptions {
            timeout: TIMEOUT,
            shown_in: None,
        };
        let answer = self
            .send(&plan.provider, &plan.credential, &request, options)
            .await
            .map_err(|failure| AsideError::Failed(failure.message()))?;
        let cost = super::request::cost(&plan.model, answer.usage);
        self.charge(session_id, cost);
        self.turns.asides.keep(session_id, question, &answer.text);

        Ok(Aside {
            answer: answer.text,
            cost,
        })
    }
}

impl Asides {
    fn earlier(&self, session_id: &str) -> Vec<(String, String)> {
        self.0.lock().unwrap().get(session_id).cloned().unwrap_or_default()
    }

    fn keep(&self, session_id: &str, question: &str, answer: &str) {
        let mut asides = self.0.lock().unwrap();
        let kept = asides.entry(session_id.to_string()).or_default();
        kept.push((question.to_string(), answer.to_string()));
        let over = kept.len().saturating_sub(KEPT);
        kept.drain(..over);
    }
}
